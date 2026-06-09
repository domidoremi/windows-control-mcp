package core

import "unicode/utf16"

var clipboardWriter = nativeClipboardSet

func writeClipboardText(env RuntimeEnv, text string) (JSONObject, error) {
	return clipboardWriter(env, text)
}

func clipboardTextLength(text string) int {
	return len(utf16.Encode([]rune(text)))
}
