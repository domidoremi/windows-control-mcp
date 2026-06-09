package core

import (
	"bufio"
	"bytes"
	"crypto/rand"
	"crypto/sha1"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"os"
	"strconv"
	"strings"
	"time"
)

type domProviderError struct {
	code     string
	message  string
	evidence JSONObject
}

func (err *domProviderError) Error() string {
	if err == nil {
		return ""
	}
	return err.message
}

type domCdpPage struct {
	ID                   string `json:"id"`
	Type                 string `json:"type"`
	Title                string `json:"title"`
	URL                  string `json:"url"`
	WebSocketDebuggerURL string `json:"webSocketDebuggerUrl"`
}

func domEndpoint(env RuntimeEnv) string {
	return strings.TrimRight(env["WINDOWS_CONTROL_MCP_CDP_ENDPOINT"], "/")
}

func domAssertConfigured(env RuntimeEnv) (string, error) {
	endpoint := domEndpoint(env)
	if endpoint == "" {
		return "", &domProviderError{code: "provider_unavailable", message: "WINDOWS_CONTROL_MCP_CDP_ENDPOINT is not configured.", evidence: JSONObject{"endpointConfigured": false}}
	}
	return endpoint, nil
}

func domFetchJSON(env RuntimeEnv, path string, output any) error {
	endpoint, err := domAssertConfigured(env)
	if err != nil {
		return err
	}
	client := http.Client{Timeout: 2 * time.Second}
	response, err := client.Get(endpoint + path)
	if err != nil {
		return &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"endpoint": endpoint}}
	}
	defer response.Body.Close()
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		return &domProviderError{code: "provider_unavailable", message: "CDP endpoint returned HTTP " + strconv.Itoa(response.StatusCode) + " for " + endpoint + path, evidence: JSONObject{"endpoint": endpoint, "statusCode": response.StatusCode}}
	}
	if err := json.NewDecoder(response.Body).Decode(output); err != nil {
		return &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"endpoint": endpoint}}
	}
	return nil
}

func domListPages(env RuntimeEnv) ([]domCdpPage, error) {
	pages := []domCdpPage{}
	if err := domFetchJSON(env, "/json/list", &pages); err != nil {
		return nil, err
	}
	return pages, nil
}

func domHealth(env RuntimeEnv) (JSONObject, error) {
	version := JSONObject{}
	if err := domFetchJSON(env, "/json/version", &version); err != nil {
		return nil, err
	}
	pages, err := domListPages(env)
	if err != nil {
		return nil, err
	}
	pageSummaries := []JSONObject{}
	for _, page := range pages {
		pageSummaries = append(pageSummaries, domPagePreview(page))
	}
	return JSONObject{
		"endpoint":        domEndpoint(env),
		"browser":         firstString(version["Browser"], version["browser"], "unknown"),
		"protocolVersion": firstString(version["Protocol-Version"], version["protocolVersion"], "unknown"),
		"pageCount":       len(pages),
		"pages":           pageSummaries,
	}, nil
}

func domFindTarget(env RuntimeEnv, query JSONObject) (JSONObject, error) {
	pages, err := domListPages(env)
	if err != nil {
		return nil, err
	}
	page, err := domSelectPage(pages, domPageConstraintsFromQuery(query), "query")
	if err != nil {
		return nil, err
	}
	if page.WebSocketDebuggerURL == "" {
		return nil, &domProviderError{code: "provider_unavailable", message: "No CDP page websocket is available.", evidence: JSONObject{"page": domPagePreview(page)}}
	}
	response, err := domCdpCall(page.WebSocketDebuggerURL, "Runtime.evaluate", JSONObject{
		"expression":    domFindExpression(query),
		"returnByValue": true,
		"awaitPromise":  false,
	}, 3*time.Second)
	if err != nil {
		return nil, err
	}
	value := domCdpResultValue(response)
	if value["found"] != true {
		return nil, &domProviderError{code: "target_not_found", message: "DOM target was not found.", evidence: JSONObject{"page": domPagePreview(page)}}
	}
	target := cloneObject(value)
	target["targetId"] = "dom:" + domFirstNonEmpty(page.ID, "page") + ":" + TraceID()
	target["route"] = "dom"
	target["page"] = JSONObject{
		"id":    nullableString(page.ID),
		"title": nullableString(page.Title),
		"url":   nullableString(page.URL),
	}
	return target, nil
}

func domClick(env RuntimeEnv, target JSONObject) (JSONObject, error) {
	return domEvaluateTargetAction(env, target, `(() => {
      const node = %s;
      if (!node) return { ok: false, reason: "target_not_found" };
      node.click();
      const rect = node.getBoundingClientRect();
      return {
        ok: true,
        action: "click",
        bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
      };
    })()`, "DOM click failed.")
}

func domScroll(env RuntimeEnv, target JSONObject, direction string, amount int) (JSONObject, error) {
	amount = clampInt(amount, 1, 20)
	delta := amount * 120
	dx := 0
	dy := 0
	if direction == "left" {
		dx = -delta
	} else if direction == "right" {
		dx = delta
	} else if direction == "up" {
		dy = -delta
	} else {
		direction = "down"
		dy = delta
	}
	expression := fmt.Sprintf(`(() => {
      const node = %s;
      if (!node) return { ok: false, reason: "target_not_found" };
      node.scrollBy ? node.scrollBy(%d, %d) : window.scrollBy(%d, %d);
      const rect = node.getBoundingClientRect();
      return {
        ok: true,
        action: "scroll",
        direction: %s,
        amount: %d,
        bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
      };
    })()`, domTargetLookupExpression(target), dx, dy, dx, dy, jsonString(direction), amount)
	return domEvaluateExpressionForTarget(env, target, expression, "DOM scroll failed.")
}

func domSetValue(env RuntimeEnv, target JSONObject, value string) (JSONObject, error) {
	expression := fmt.Sprintf(`(() => {
      const node = %s;
      const value = %s;
      if (!node) return { ok: false, reason: "target_not_found" };
      if ("value" in node) {
        node.value = value;
      } else if (node.isContentEditable) {
        node.textContent = value;
      } else {
        return { ok: false, reason: "intrusive_fallback_required" };
      }
      node.dispatchEvent(new Event("input", { bubbles: true }));
      node.dispatchEvent(new Event("change", { bubbles: true }));
      const rect = node.getBoundingClientRect();
      return {
        ok: true,
        action: "setValue",
        valueLength: value.length,
        bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
      };
    })()`, domTargetLookupExpression(target), jsonString(value))
	return domEvaluateExpressionForTarget(env, target, expression, "DOM setValue failed.")
}

func domSelect(env RuntimeEnv, target JSONObject, value string) (JSONObject, error) {
	expression := fmt.Sprintf(`(() => {
      const node = %s;
      const value = %s;
      if (!node) return { ok: false, reason: "target_not_found" };
      if (!(node instanceof HTMLSelectElement)) {
        return { ok: false, reason: "intrusive_fallback_required" };
      }
      const options = Array.from(node.options);
      const option = options.find((item) => item.value === value || item.label === value || item.text === value);
      if (!option) {
        return { ok: false, reason: "target_not_found" };
      }
      node.value = option.value;
      option.selected = true;
      node.dispatchEvent(new Event("input", { bubbles: true }));
      node.dispatchEvent(new Event("change", { bubbles: true }));
      const rect = node.getBoundingClientRect();
      return {
        ok: true,
        action: "select",
        selectedIndex: node.selectedIndex,
        optionCount: options.length,
        valueLength: value.length,
        bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
      };
    })()`, domTargetLookupExpression(target), jsonString(value))
	return domEvaluateExpressionForTarget(env, target, expression, "DOM select failed.")
}

func domCapture(env RuntimeEnv, target JSONObject, outputPath string) (JSONObject, error) {
	page, err := domPageForTarget(env, target)
	if err != nil {
		return nil, err
	}
	response, err := domCdpCall(page.WebSocketDebuggerURL, "Page.captureScreenshot", JSONObject{"format": "png", "fromSurface": true}, 10*time.Second)
	if err != nil {
		return nil, err
	}
	result := objectValue(response["result"])
	data := stringValue(result["data"], "")
	if data == "" {
		return nil, &domProviderError{code: "provider_unavailable", message: "CDP screenshot response did not include image data.", evidence: JSONObject{"page": domPagePreview(page)}}
	}
	image, err := base64.StdEncoding.DecodeString(data)
	if err != nil {
		return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"page": domPagePreview(page)}}
	}
	if err := os.WriteFile(outputPath, image, 0o644); err != nil {
		return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"path": outputPath}}
	}
	return JSONObject{
		"provider":         "dom",
		"mode":             "cdp",
		"path":             outputPath,
		"bytes":            len(image),
		"left":             nil,
		"top":              nil,
		"width":            nil,
		"height":           nil,
		"captureMethod":    "cdp-page-capture",
		"captureReliable":  true,
		"fallbackRequired": false,
		"windowState":      "content-captured",
		"targetId":         nullable(target["targetId"]),
		"page":             target["page"],
	}, nil
}

func domEvaluateTargetAction(env RuntimeEnv, target JSONObject, format string, fallbackMessage string) (JSONObject, error) {
	expression := fmt.Sprintf(format, domTargetLookupExpression(target))
	return domEvaluateExpressionForTarget(env, target, expression, fallbackMessage)
}

func domEvaluateExpressionForTarget(env RuntimeEnv, target JSONObject, expression string, fallbackMessage string) (JSONObject, error) {
	page, err := domPageForTarget(env, target)
	if err != nil {
		return nil, err
	}
	response, err := domCdpCall(page.WebSocketDebuggerURL, "Runtime.evaluate", JSONObject{
		"expression":    expression,
		"returnByValue": true,
		"awaitPromise":  false,
	}, 3*time.Second)
	if err != nil {
		return nil, err
	}
	value := domCdpResultValue(response)
	if value["ok"] != true {
		reason := stringValue(value["reason"], fallbackMessage)
		code := "provider_unavailable"
		message := reason
		if reason == "target_not_found" {
			code = "stale_target"
			message = "DOM target was not found on the current page."
		}
		if reason == "intrusive_fallback_required" {
			code = "intrusive_fallback_required"
			message = "DOM node does not expose a low-impact route."
		}
		return nil, &domProviderError{code: code, message: message, evidence: JSONObject{"page": domPagePreview(page)}}
	}
	value["page"] = target["page"]
	return value, nil
}

func domPageForTarget(env RuntimeEnv, target JSONObject) (domCdpPage, error) {
	pages, err := domListPages(env)
	if err != nil {
		return domCdpPage{}, err
	}
	page, err := domSelectPage(pages, domPageConstraintsFromTarget(target), "target")
	if err != nil {
		return domCdpPage{}, err
	}
	if page.WebSocketDebuggerURL == "" {
		return domCdpPage{}, &domProviderError{code: "provider_unavailable", message: "No CDP page websocket is available.", evidence: JSONObject{"page": domPagePreview(page)}}
	}
	return page, nil
}

func domCdpResultValue(response JSONObject) JSONObject {
	result := objectValue(response["result"])
	inner := objectValue(result["result"])
	return objectValue(inner["value"])
}

type domPageConstraints struct {
	pageID    string
	pageURL   string
	pageTitle string
}

func domPageConstraintsFromQuery(query JSONObject) domPageConstraints {
	return domPageConstraints{
		pageID:    nonEmptyString(query["pageId"]),
		pageURL:   domFirstNonEmpty(nonEmptyString(query["pageUrl"]), nonEmptyString(query["url"])),
		pageTitle: domFirstNonEmpty(nonEmptyString(query["pageTitle"]), nonEmptyString(query["title"])),
	}
}

func domPageConstraintsFromTarget(target JSONObject) domPageConstraints {
	page := objectValue(target["page"])
	if pageID := nonEmptyString(page["id"]); pageID != "" {
		return domPageConstraints{pageID: pageID}
	}
	return domPageConstraints{pageURL: nonEmptyString(page["url"]), pageTitle: nonEmptyString(page["title"])}
}

func domSelectPage(pages []domCdpPage, constraints domPageConstraints, source string) (domCdpPage, error) {
	candidates := domSelectablePages(pages)
	if len(candidates) == 0 {
		return domCdpPage{}, &domProviderError{code: "provider_unavailable", message: "No CDP page websocket is available.", evidence: JSONObject{"pageCount": len(pages)}}
	}
	constrained := constraints.pageID != "" || constraints.pageURL != "" || constraints.pageTitle != ""
	matches := candidates
	if constrained {
		matches = []domCdpPage{}
		for _, page := range candidates {
			if domPageSatisfiesConstraints(page, constraints) {
				matches = append(matches, page)
			}
		}
	}
	if len(matches) == 1 {
		return matches[0], nil
	}
	evidence := JSONObject{
		"source":             source,
		"pageCount":          len(candidates),
		"pageMatches":        len(matches),
		"requestedPageId":    nullableString(constraints.pageID),
		"requestedPageUrl":   nullableString(constraints.pageURL),
		"requestedPageTitle": nullableString(constraints.pageTitle),
		"pages":              domPagePreviews(candidates, 8),
	}
	if len(matches) == 0 {
		code := "target_not_found"
		message := "DOM page constraints did not match a current CDP page."
		if source == "target" && constraints.pageID != "" {
			code = "stale_target"
			message = "DOM target page is no longer available."
		}
		return domCdpPage{}, &domProviderError{code: code, message: message, evidence: evidence}
	}
	return domCdpPage{}, &domProviderError{code: "validation_failed", message: "DOM page selection is ambiguous; provide pageId, pageUrl, or pageTitle.", evidence: evidence}
}

func domSelectablePages(pages []domCdpPage) []domCdpPage {
	withSocket := []domCdpPage{}
	for _, page := range pages {
		if page.WebSocketDebuggerURL != "" {
			withSocket = append(withSocket, page)
		}
	}
	pageType := []domCdpPage{}
	for _, page := range withSocket {
		if page.Type == "page" {
			pageType = append(pageType, page)
		}
	}
	if len(pageType) > 0 {
		return pageType
	}
	return withSocket
}

func domPageSatisfiesConstraints(page domCdpPage, constraints domPageConstraints) bool {
	if constraints.pageID != "" && page.ID != constraints.pageID {
		return false
	}
	if constraints.pageURL != "" && page.URL != constraints.pageURL && !strings.Contains(page.URL, constraints.pageURL) {
		return false
	}
	if constraints.pageTitle != "" && page.Title != constraints.pageTitle && !strings.Contains(page.Title, constraints.pageTitle) {
		return false
	}
	return true
}

func domPagePreview(page domCdpPage) JSONObject {
	return JSONObject{"id": nullableString(page.ID), "type": nullableString(page.Type), "title": nullableString(page.Title), "url": nullableString(page.URL)}
}

func domPagePreviews(pages []domCdpPage, limit int) []JSONObject {
	if len(pages) < limit {
		limit = len(pages)
	}
	output := []JSONObject{}
	for _, page := range pages[:limit] {
		output = append(output, domPagePreview(page))
	}
	return output
}

func domFindExpression(query JSONObject) string {
	selector := stringValue(query["selector"], "")
	text := stringValue(query["text"], "")
	role := stringValue(query["role"], "")
	return fmt.Sprintf(`(() => {
    const selector = %s;
    const text = %s;
    const role = %s;
    const all = selector ? Array.from(document.querySelectorAll(selector)) : Array.from(document.querySelectorAll("*"));
    const match = all.find((node) => {
      const byText = !text || (node.textContent || "").includes(text);
      const byRole = !role || node.getAttribute("role") === role || node.getAttribute("aria-role") === role;
      return byText && byRole;
    });
    if (!match) return { found: false };
    const rect = match.getBoundingClientRect();
    return {
      found: true,
      tagName: match.tagName,
      id: match.id || null,
      role: match.getAttribute("role") || null,
      name: match.getAttribute("aria-label") || (match.textContent || "").trim().slice(0, 200),
      bounds: { left: rect.left, top: rect.top, width: rect.width, height: rect.height },
      href: match.href || null
    };
  })()`, jsonString(selector), jsonString(text), jsonString(role))
}

func domTargetLookupExpression(target JSONObject) string {
	id := stringValue(target["id"], "")
	role := stringValue(target["role"], "")
	name := stringValue(target["name"], "")
	tagName := stringValue(target["tagName"], "")
	return fmt.Sprintf(`(() => {
    const id = %s;
    const role = %s;
    const name = %s;
    const tagName = %s;
    if (id) {
      const byId = document.getElementById(id);
      if (byId) return byId;
    }
    const all = Array.from(document.querySelectorAll("*"));
    return all.find((node) => {
      const byRole = !role || node.getAttribute("role") === role || node.getAttribute("aria-role") === role;
      const byName = !name || (node.getAttribute("aria-label") || node.textContent || "").includes(name);
      const byTag = !tagName || node.tagName === tagName;
      return byRole && byName && byTag;
    }) || null;
  })()`, jsonString(id), jsonString(role), jsonString(name), jsonString(tagName))
}

func domCdpCall(wsURL string, method string, params JSONObject, timeout time.Duration) (JSONObject, error) {
	parsed, err := url.Parse(wsURL)
	if err != nil {
		return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"method": method}}
	}
	if parsed.Scheme != "ws" {
		return nil, &domProviderError{code: "provider_unavailable", message: "Only ws:// CDP websocket endpoints are supported by native Go DOM provider.", evidence: JSONObject{"method": method, "scheme": parsed.Scheme}}
	}
	host := parsed.Host
	if !strings.Contains(host, ":") {
		host += ":80"
	}
	conn, err := net.DialTimeout("tcp", host, timeout)
	if err != nil {
		return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"method": method}}
	}
	defer conn.Close()
	_ = conn.SetDeadline(time.Now().Add(timeout))
	reader := bufio.NewReader(conn)
	keyBytes := make([]byte, 16)
	if _, err := rand.Read(keyBytes); err != nil {
		return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"method": method}}
	}
	key := base64.StdEncoding.EncodeToString(keyBytes)
	path := parsed.RequestURI()
	if path == "" {
		path = "/"
	}
	request := strings.Join([]string{
		"GET " + path + " HTTP/1.1",
		"Host: " + parsed.Host,
		"Upgrade: websocket",
		"Connection: Upgrade",
		"Sec-WebSocket-Key: " + key,
		"Sec-WebSocket-Version: 13",
		"",
		"",
	}, "\r\n")
	if _, err := conn.Write([]byte(request)); err != nil {
		return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"method": method}}
	}
	status, headers, err := readWebSocketHandshake(reader)
	if err != nil {
		return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"method": method}}
	}
	if !strings.Contains(status, " 101 ") {
		return nil, &domProviderError{code: "provider_unavailable", message: "CDP websocket upgrade failed: " + status, evidence: JSONObject{"method": method}}
	}
	if accept := headers["sec-websocket-accept"]; accept != "" && accept != websocketAccept(key) {
		return nil, &domProviderError{code: "provider_unavailable", message: "CDP websocket accept header mismatch.", evidence: JSONObject{"method": method}}
	}
	payload, _ := json.Marshal(JSONObject{"id": 1, "method": method, "params": params})
	if _, err := conn.Write(maskedWebSocketTextFrame(payload)); err != nil {
		return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"method": method}}
	}
	for {
		message, opcode, err := readWebSocketFrame(reader)
		if err != nil {
			return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"method": method}}
		}
		if opcode == 8 {
			return nil, &domProviderError{code: "provider_unavailable", message: "CDP websocket closed before response.", evidence: JSONObject{"method": method}}
		}
		if opcode != 1 {
			continue
		}
		response := JSONObject{}
		if err := json.Unmarshal(message, &response); err != nil {
			return nil, &domProviderError{code: "provider_unavailable", message: err.Error(), evidence: JSONObject{"method": method}}
		}
		if int(numberValue(response["id"], 0)) != 1 {
			continue
		}
		if errorObject := objectValue(response["error"]); len(errorObject) > 0 {
			return nil, &domProviderError{code: "provider_unavailable", message: stringValue(errorObject["message"], "CDP "+method+" failed."), evidence: JSONObject{"method": method}}
		}
		return response, nil
	}
}

func readWebSocketHandshake(reader *bufio.Reader) (string, map[string]string, error) {
	status, err := reader.ReadString('\n')
	if err != nil {
		return "", nil, err
	}
	status = strings.TrimRight(status, "\r\n")
	headers := map[string]string{}
	for {
		line, err := reader.ReadString('\n')
		if err != nil {
			return "", nil, err
		}
		line = strings.TrimRight(line, "\r\n")
		if line == "" {
			break
		}
		key, value, ok := strings.Cut(line, ":")
		if ok {
			headers[strings.ToLower(strings.TrimSpace(key))] = strings.TrimSpace(value)
		}
	}
	return status, headers, nil
}

func readWebSocketFrame(reader *bufio.Reader) ([]byte, byte, error) {
	header := make([]byte, 2)
	if _, err := io.ReadFull(reader, header); err != nil {
		return nil, 0, err
	}
	opcode := header[0] & 0x0f
	masked := header[1]&0x80 != 0
	length := int64(header[1] & 0x7f)
	if length == 126 {
		extended := make([]byte, 2)
		if _, err := io.ReadFull(reader, extended); err != nil {
			return nil, 0, err
		}
		length = int64(binary.BigEndian.Uint16(extended))
	} else if length == 127 {
		extended := make([]byte, 8)
		if _, err := io.ReadFull(reader, extended); err != nil {
			return nil, 0, err
		}
		value := binary.BigEndian.Uint64(extended)
		if value > uint64(1<<31-1) {
			return nil, 0, errors.New("CDP websocket frame is too large")
		}
		length = int64(value)
	}
	mask := []byte{}
	if masked {
		mask = make([]byte, 4)
		if _, err := io.ReadFull(reader, mask); err != nil {
			return nil, 0, err
		}
	}
	payload := make([]byte, length)
	if _, err := io.ReadFull(reader, payload); err != nil {
		return nil, 0, err
	}
	if masked {
		for index := range payload {
			payload[index] ^= mask[index%4]
		}
	}
	return payload, opcode, nil
}

func maskedWebSocketTextFrame(payload []byte) []byte {
	header := bytes.Buffer{}
	header.WriteByte(0x81)
	length := len(payload)
	if length < 126 {
		header.WriteByte(byte(length) | 0x80)
	} else if length <= 0xffff {
		header.WriteByte(126 | 0x80)
		_ = binary.Write(&header, binary.BigEndian, uint16(length))
	} else {
		header.WriteByte(127 | 0x80)
		_ = binary.Write(&header, binary.BigEndian, uint64(length))
	}
	mask := make([]byte, 4)
	_, _ = rand.Read(mask)
	header.Write(mask)
	masked := make([]byte, len(payload))
	for index, value := range payload {
		masked[index] = value ^ mask[index%4]
	}
	header.Write(masked)
	return header.Bytes()
}

func websocketAccept(key string) string {
	hash := sha1.Sum([]byte(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
	return base64.StdEncoding.EncodeToString(hash[:])
}

func domErrorCode(err error, fallback string) string {
	if providerErr := (*domProviderError)(nil); errors.As(err, &providerErr) && providerErr.code != "" {
		return providerErr.code
	}
	return fallback
}

func domErrorEvidence(err error) JSONObject {
	if providerErr := (*domProviderError)(nil); errors.As(err, &providerErr) {
		return cloneObject(providerErr.evidence)
	}
	return JSONObject{}
}

func jsonString(value string) string {
	encoded, _ := json.Marshal(value)
	return string(encoded)
}

func nonEmptyString(value any) string {
	return strings.TrimSpace(stringValue(value, ""))
}

func domFirstNonEmpty(values ...string) string {
	for _, value := range values {
		if value != "" {
			return value
		}
	}
	return ""
}

func firstString(first any, second any, fallback string) string {
	if value := stringValue(first, ""); value != "" {
		return value
	}
	return stringValue(second, fallback)
}
