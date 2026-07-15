package smoke

import (
	"bufio"
	"bytes"
	"crypto/sha1"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
)

type mockCDPPage struct {
	ID                   string `json:"id"`
	Type                 string `json:"type"`
	Title                string `json:"title"`
	URL                  string `json:"url"`
	WebSocketDebuggerURL string `json:"webSocketDebuggerUrl"`
}

type mockCDPServer struct {
	server   *httptest.Server
	mu       sync.Mutex
	pages    []mockCDPPage
	firstErr error
}

func startMockCDPServer() *mockCDPServer {
	mock := &mockCDPServer{
		pages: []mockCDPPage{{
			ID:    "page-1",
			Type:  "page",
			Title: "Mock Page",
			URL:   "https://example.test/",
		}},
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/json/version", mock.handleVersion)
	mux.HandleFunc("/json/list", mock.handleList)
	mux.HandleFunc("/devtools/page/", mock.handleWebSocket)
	mock.server = httptest.NewServer(mux)
	return mock
}

func (mock *mockCDPServer) Endpoint() string {
	return mock.server.URL
}

func (mock *mockCDPServer) SetPages(pages []mockCDPPage) {
	mock.mu.Lock()
	defer mock.mu.Unlock()
	mock.pages = append([]mockCDPPage{}, pages...)
}

func (mock *mockCDPServer) Err() error {
	mock.mu.Lock()
	defer mock.mu.Unlock()
	return mock.firstErr
}

func (mock *mockCDPServer) Close() {
	if mock == nil || mock.server == nil {
		return
	}
	mock.server.CloseClientConnections()
	mock.server.Close()
}

func (mock *mockCDPServer) pagesWithSockets() []mockCDPPage {
	mock.mu.Lock()
	defer mock.mu.Unlock()
	pages := make([]mockCDPPage, 0, len(mock.pages))
	for _, page := range mock.pages {
		next := page
		if next.Type == "" {
			next.Type = "page"
		}
		if next.Title == "" {
			next.Title = "Mock Page"
		}
		if next.URL == "" {
			next.URL = "https://example.test/"
		}
		if next.WebSocketDebuggerURL == "" && next.ID != "" {
			next.WebSocketDebuggerURL = strings.Replace(mock.server.URL, "http://", "ws://", 1) + "/devtools/page/" + next.ID
		}
		pages = append(pages, next)
	}
	return pages
}

func (mock *mockCDPServer) recordError(err error) {
	if err == nil {
		return
	}
	mock.mu.Lock()
	defer mock.mu.Unlock()
	if mock.firstErr == nil {
		mock.firstErr = err
	}
}

func (mock *mockCDPServer) handleVersion(response http.ResponseWriter, _ *http.Request) {
	response.Header().Set("content-type", "application/json")
	if err := json.NewEncoder(response).Encode(map[string]any{"Browser": "MockChrome/1.0", "Protocol-Version": "1.3"}); err != nil {
		mock.recordError(fmt.Errorf("encode mock CDP version: %w", err))
	}
}

func (mock *mockCDPServer) handleList(response http.ResponseWriter, _ *http.Request) {
	response.Header().Set("content-type", "application/json")
	if err := json.NewEncoder(response).Encode(mock.pagesWithSockets()); err != nil {
		mock.recordError(fmt.Errorf("encode mock CDP pages: %w", err))
	}
}

func (mock *mockCDPServer) handleWebSocket(response http.ResponseWriter, request *http.Request) {
	hijacker, ok := response.(http.Hijacker)
	if !ok {
		http.Error(response, "websocket hijack unavailable", http.StatusInternalServerError)
		mock.recordError(errors.New("mock CDP websocket hijack unavailable"))
		return
	}
	conn, readWriter, err := hijacker.Hijack()
	if err != nil {
		mock.recordError(fmt.Errorf("hijack mock CDP websocket: %w", err))
		return
	}
	defer conn.Close()
	if err := mock.serveWebSocket(conn, readWriter.Reader, request.Header.Get("Sec-WebSocket-Key")); err != nil {
		mock.recordError(err)
	}
}

func (mock *mockCDPServer) serveWebSocket(conn net.Conn, reader *bufio.Reader, key string) error {
	accept := mockWebSocketAccept(key)
	if _, err := conn.Write([]byte(strings.Join([]string{
		"HTTP/1.1 101 Switching Protocols",
		"Upgrade: websocket",
		"Connection: Upgrade",
		"Sec-WebSocket-Accept: " + accept,
		"",
		"",
	}, "\r\n"))); err != nil {
		return fmt.Errorf("write mock CDP websocket handshake: %w", err)
	}
	payload, opcode, err := readMockWebSocketFrame(reader)
	if err != nil {
		return fmt.Errorf("read mock CDP websocket frame: %w", err)
	}
	if opcode == 8 {
		_, _ = conn.Write([]byte{0x88, 0x00})
		return nil
	}
	if opcode != 1 {
		return fmt.Errorf("mock CDP websocket opcode=%d, want text", opcode)
	}
	message := map[string]any{}
	if err := json.Unmarshal(payload, &message); err != nil {
		return fmt.Errorf("decode mock CDP request: %w", err)
	}
	encoded, err := json.Marshal(mock.cdpResponse(message))
	if err != nil {
		return fmt.Errorf("encode mock CDP response: %w", err)
	}
	if _, err := conn.Write(unmaskedMockWebSocketTextFrame(encoded)); err != nil {
		return fmt.Errorf("write mock CDP response: %w", err)
	}
	return nil
}

func (mock *mockCDPServer) cdpResponse(message map[string]any) map[string]any {
	method, _ := message["method"].(string)
	id := message["id"]
	if method == "Page.captureScreenshot" {
		return map[string]any{
			"id": id,
			"result": map[string]any{
				"data": base64.StdEncoding.EncodeToString([]byte("mock-png")),
			},
		}
	}
	if method != "Runtime.evaluate" {
		return map[string]any{"id": id, "error": map[string]any{"message": "unsupported mock method: " + method}}
	}
	params, _ := message["params"].(map[string]any)
	expression, _ := params["expression"].(string)
	value := map[string]any{
		"found":   true,
		"tagName": "BUTTON",
		"id":      "save",
		"role":    "button",
		"name":    "Save",
		"bounds":  map[string]any{"left": 10, "top": 20, "width": 80, "height": 24},
		"href":    nil,
	}
	switch {
	case strings.Contains(expression, `action: "click"`):
		value = map[string]any{"ok": true, "action": "click", "bounds": map[string]any{"left": 10, "top": 20, "width": 80, "height": 24}}
	case strings.Contains(expression, `action: "scroll"`):
		value = map[string]any{"ok": true, "action": "scroll", "direction": "down", "amount": 2, "bounds": map[string]any{"left": 10, "top": 20, "width": 80, "height": 24}}
	}
	return map[string]any{
		"id": id,
		"result": map[string]any{
			"result": map[string]any{"value": value},
		},
	}
}

func readMockWebSocketFrame(reader *bufio.Reader) ([]byte, byte, error) {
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
			return nil, 0, errors.New("mock CDP websocket frame is too large")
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

func unmaskedMockWebSocketTextFrame(payload []byte) []byte {
	frame := bytes.Buffer{}
	frame.WriteByte(0x81)
	switch length := len(payload); {
	case length < 126:
		frame.WriteByte(byte(length))
	case length <= 0xffff:
		frame.WriteByte(126)
		_ = binary.Write(&frame, binary.BigEndian, uint16(length))
	default:
		frame.WriteByte(127)
		_ = binary.Write(&frame, binary.BigEndian, uint64(length))
	}
	frame.Write(payload)
	return frame.Bytes()
}

func mockWebSocketAccept(key string) string {
	hash := sha1.Sum([]byte(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
	return base64.StdEncoding.EncodeToString(hash[:])
}
