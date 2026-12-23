package main

import (
	"encoding/json"
	"io"
	"log/slog"
	"net"
	"testing"
	"time"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// testLogger 返回丢弃输出的日志器，避免单测噪声。
func testLogger() *slog.Logger {
	return slog.New(slog.NewTextHandler(io.Discard, nil))
}

// testConfig 构造会话与方法测试共用的一致配置；数据目录用临时目录。
func testConfig(t *testing.T) config {
	t.Helper()
	return config{
		id:           pluginID,
		version:      "0.1.0",
		requiresKore: ">=0.1.20 <0.2.0",
		capabilities: []string{"panel-desktop:ui"},
		dataDir:      t.TempDir(),
		startedAt:    time.Now(),
	}
}

// newTestPlugin 用测试配置构造插件；契约损坏时直接失败。
func newTestPlugin(t *testing.T) *panelPlugin {
	t.Helper()
	plugin, err := newPanelPlugin(testConfig(t))
	if err != nil {
		t.Fatalf("构造插件失败: %v", err)
	}
	return plugin
}

// invoke 分发一次请求并断言不是 shutdown；params 为空串表示不带参数。
func invoke(t *testing.T, plugin *panelPlugin, method, params string) *pluginapi.Response {
	t.Helper()
	request := &pluginapi.Request{Type: pluginapi.TypeRequest, ID: "0123456789abcdef0123456789abcdef", ReqID: "r-test", Method: method}
	if params != "" {
		request.Params = json.RawMessage(params)
	}
	response, shutdown := plugin.dispatch(request)
	if shutdown {
		t.Fatalf("方法 %s 不应触发 shutdown", method)
	}
	if response.Type != pluginapi.TypeResponse || response.ID != request.ID || response.ReqID != request.ReqID {
		t.Fatalf("响应信封未回显请求: %+v", response)
	}
	return response
}

// decodeResult 把成功响应解码为显式结果类型。
func decodeResult[T any](t *testing.T, response *pluginapi.Response) T {
	t.Helper()
	if response.Error != nil {
		t.Fatalf("方法失败: %v", response.Error)
	}
	var value T
	if err := json.Unmarshal(response.Result, &value); err != nil {
		t.Fatalf("解码结果失败: %v（原始 %s）", err, response.Result)
	}
	return value
}

// TestDispatchProtocolMethods 覆盖协议保留方法：ping / reload / shutdown / 未知方法。
func TestDispatchProtocolMethods(t *testing.T) {
	plugin := newTestPlugin(t)

	ping := decodeResult[pingResult](t, invoke(t, plugin, "kore.ping", ""))
	if ping.Status != "ready" {
		t.Fatalf("kore.ping.status = %q，期望 ready", ping.Status)
	}
	if ping.Goroutines <= 0 {
		t.Fatalf("kore.ping.goroutines = %d，期望 > 0", ping.Goroutines)
	}

	if response := invoke(t, plugin, "kore.reload", ""); response.Error != nil || string(response.Result) != `{"ok":true,"config_digest":""}` {
		t.Fatalf("kore.reload = %+v / %s", response.Error, response.Result)
	}

	response, shutdown := plugin.dispatch(&pluginapi.Request{Type: pluginapi.TypeRequest, ID: "0123456789abcdef0123456789abcdef", Method: "kore.shutdown"})
	if !shutdown {
		t.Fatal("kore.shutdown 必须返回 shutdown=true")
	}
	if response.Error != nil {
		t.Fatalf("kore.shutdown 失败: %v", response.Error)
	}
}

// TestDispatchUnknownMethod 校验未知方法与越域方法都 fail-closed 为 E_NOTFOUND。
func TestDispatchUnknownMethod(t *testing.T) {
	plugin := newTestPlugin(t)
	for _, method := range []string{"panel-desktop.unknown", "other.manifest", "manifest", ""} {
		response := invoke(t, plugin, method, "")
		if response.Error == nil || response.Error.Code != pluginapi.E_NOTFOUND {
			t.Fatalf("方法 %q 应回 E_NOTFOUND，实际 %+v", method, response.Error)
		}
	}
}

// TestServeLoop 用 net.Pipe 验证会话循环：ping→pong、request→response、shutdown 退出。
func TestServeLoop(t *testing.T) {
	client, server := net.Pipe()
	cfg := testConfig(t)
	done := make(chan error, 1)
	go func() {
		err := serve(server, cfg, testLogger())
		_ = server.Close()
		done <- err
	}()

	// 传输层 ping 必须原样回填 ts。
	if err := pluginapi.WriteJSON(client, &pluginapi.Ping{Type: pluginapi.TypePing, TS: 42}); err != nil {
		t.Fatalf("发送 ping: %v", err)
	}
	payload, err := pluginapi.ReadFrame(client, pluginapi.MaxFrameSize)
	if err != nil {
		t.Fatalf("读取 pong: %v", err)
	}
	env, err := pluginapi.DecodeFrame(payload)
	if err != nil {
		t.Fatalf("解码 pong: %v", err)
	}
	pong, ok := env.(*pluginapi.Pong)
	if !ok || pong.TS != 42 {
		t.Fatalf("pong = %#v，期望 ts=42", env)
	}

	// 业务请求：manifest 必须成功。
	request := &pluginapi.Request{Type: pluginapi.TypeRequest, ID: "0123456789abcdef0123456789abcdef", ReqID: "r-serve", Method: pluginID + ".manifest"}
	if err := pluginapi.WriteJSON(client, request); err != nil {
		t.Fatalf("发送 request: %v", err)
	}
	payload, err = pluginapi.ReadFrame(client, pluginapi.MaxFrameSize)
	if err != nil {
		t.Fatalf("读取 response: %v", err)
	}
	env, err = pluginapi.DecodeFrame(payload)
	if err != nil {
		t.Fatalf("解码 response: %v", err)
	}
	response, ok := env.(*pluginapi.Response)
	if !ok || response.Error != nil || response.ReqID != "r-serve" {
		t.Fatalf("response = %#v", env)
	}

	// kore.shutdown 后会话循环必须优雅退出（exit 0）。
	shutdown := &pluginapi.Request{Type: pluginapi.TypeRequest, ID: "fedcba9876543210fedcba9876543210", Method: "kore.shutdown"}
	if err := pluginapi.WriteJSON(client, shutdown); err != nil {
		t.Fatalf("发送 shutdown: %v", err)
	}
	if _, err := pluginapi.ReadFrame(client, pluginapi.MaxFrameSize); err != nil {
		t.Fatalf("读取 shutdown 响应: %v", err)
	}
	_ = client.Close()
	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("serve 返回错误: %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("serve 未在 shutdown 后退出")
	}
}
