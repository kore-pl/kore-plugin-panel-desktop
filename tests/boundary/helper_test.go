// Package boundary 是 panel-desktop 的黑盒边界用例（G-20 判据①）。
//
// panel-desktop 是单 main 包，测试无法 import 内部执行面；全部用例拉真实二进制、
// 走真实 UDS 与 kore.plugin.v1 帧协议，不 mock、不写恒真断言。
// 四类覆盖分别落在 invalid_input_test.go（异常输入）、concurrency_test.go（并发）、
// permission_test.go（权限）、exhaust_test.go（资源耗尽）；
// info_contract_test.go 与 result_invariants_test.go 核对 info.json 契约与方法返回不变量。
package boundary

import (
	"bytes"
	"encoding/json"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

const (
	// boundaryTimeout 是单次协议交互的超时预算。
	boundaryTimeout = 10 * time.Second
	// helloGrace 覆盖插件 2s 握手预算与进程启动余量。
	helloGrace = 6 * time.Second
	// tokenSentinel 是注入到 KORE_PLUGIN_TOKEN 的哨兵值，用于断言响应与日志不泄露凭据。
	tokenSentinel = "sentinel-panel-desktop-token-do-not-leak"
	// shPrefixKey 是「用 sh -c 前缀施加 rlimit」的内部环境键，不落进插件环境。
	shPrefixKey = "__SH_PREFIX"
)

var (
	rootDir  string
	plainBin string
	raceBin  string
)

// TestMain 从当前源码构建两个真实二进制：plainBin 用于功能/权限/资源用例，
// raceBin 带 -race 插桩，用于并发用例（只有插桩过的进程，"并发无数据竞争"才被验证）。
func TestMain(m *testing.M) {
	code := func() int {
		dir, err := os.Getwd()
		if err != nil {
			fmt.Fprintf(os.Stderr, "取工作目录失败: %v\n", err)
			return 1
		}
		rootDir = findRoot(dir)
		if rootDir == "" {
			fmt.Fprintln(os.Stderr, "未找到仓根（含 go.mod）")
			return 1
		}
		outDir, err := os.MkdirTemp("", "kore-panel-desktop-boundary-")
		if err != nil {
			fmt.Fprintf(os.Stderr, "建临时构建目录失败: %v\n", err)
			return 1
		}
		defer func() { _ = os.RemoveAll(outDir) }()

		plainBin = filepath.Join(outDir, "panel-desktop")
		if out, buildErr := buildBinary(plainBin, false); buildErr != nil {
			fmt.Fprintf(os.Stderr, "构建 panel-desktop 失败: %v\n%s\n", buildErr, out)
			return 1
		}
		raceBin = filepath.Join(outDir, "panel-desktop-race")
		if out, buildErr := buildBinary(raceBin, true); buildErr != nil {
			fmt.Fprintf(os.Stderr, "构建 -race 插桩 panel-desktop 失败: %v\n%s\n", buildErr, out)
			return 1
		}
		return m.Run()
	}()
	os.Exit(code)
}

// findRoot 从起点向上找含 go.mod 的仓根。
func findRoot(start string) string {
	dir := start
	for i := 0; i < 8; i++ {
		if _, err := os.Stat(filepath.Join(dir, "go.mod")); err == nil {
			return dir
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return ""
		}
		dir = parent
	}
	return ""
}

// buildBinary 在仓根构建插件；race=true 时开启 -race 插桩（需 cgo）。
func buildBinary(out string, race bool) ([]byte, error) {
	args := []string{"build", "-trimpath", "-buildvcs=false", "-o", out}
	if race {
		args = append(args, "-race")
	}
	args = append(args, ".")
	cmd := exec.Command("go", args...)
	cmd.Dir = rootDir
	if race {
		cmd.Env = append(os.Environ(), "CGO_ENABLED=1", "GOWORK=off")
	} else {
		cmd.Env = append(os.Environ(), "CGO_ENABLED=0", "GOWORK=off")
	}
	return cmd.CombinedOutput()
}

// syncBuffer 是并发安全的 stderr 收集器，保证 -race 报告被完整读回。
type syncBuffer struct {
	mu  sync.Mutex
	buf bytes.Buffer
}

func (b *syncBuffer) Write(p []byte) (int, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.buf.Write(p)
}

func (b *syncBuffer) String() string {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.buf.String()
}

// process 是一个真实插件进程 + 测试扮演的内核侧连接。
type process struct {
	cmd     *exec.Cmd
	conn    net.Conn
	stderr  *syncBuffer
	waitErr error
}

// startPluginNoFatal 在临时 UDS 上拉起真实插件；错误以返回值给出（goroutine 安全）。
// dataDir 为空时显式不设置 KORE_PLUGIN_DATA（用于验证 fail-closed）。
func startPluginNoFatal(binary, dataDir string, extraEnv map[string]string) (*process, func(), error) {
	dir, err := os.MkdirTemp("", "kore-pd-boundary-")
	if err != nil {
		return nil, func() {}, fmt.Errorf("建临时运行目录失败: %w", err)
	}
	sock := filepath.Join(dir, "kore.sock")
	ln, err := net.Listen("unix", sock)
	if err != nil {
		_ = os.RemoveAll(dir)
		return nil, func() {}, fmt.Errorf("监听临时 UDS 失败: %w", err)
	}

	shPrefix := extraEnv[shPrefixKey]
	var cmd *exec.Cmd
	if shPrefix != "" {
		cmd = exec.Command("sh", "-c", shPrefix+`; exec "$0"`, binary)
	} else {
		cmd = exec.Command(binary)
	}
	merged := map[string]string{}
	for _, kv := range os.Environ() {
		if key, value, ok := strings.Cut(kv, "="); ok {
			merged[key] = value
		}
	}
	merged["KORE_PLUGIN_SOCK"] = sock
	merged["KORE_PLUGIN_ID"] = "panel-desktop"
	merged["KORE_PLUGIN_TOKEN"] = tokenSentinel
	merged["KORE_LOG_LEVEL"] = "error"
	if dataDir != "" {
		merged["KORE_PLUGIN_DATA"] = dataDir
	} else {
		delete(merged, "KORE_PLUGIN_DATA")
	}
	for key, value := range extraEnv {
		if key == shPrefixKey {
			continue
		}
		merged[key] = value
	}
	cmd.Env = make([]string, 0, len(merged))
	for key, value := range merged {
		cmd.Env = append(cmd.Env, key+"="+value)
	}
	stderr := &syncBuffer{}
	cmd.Stderr = stderr
	if err := cmd.Start(); err != nil {
		_ = ln.Close()
		_ = os.RemoveAll(dir)
		return nil, func() {}, fmt.Errorf("启动插件失败: %w", err)
	}
	p := &process{cmd: cmd, stderr: stderr}
	cleanup := func() {
		if p.conn != nil {
			_ = p.conn.Close()
		}
		if cmd.Process != nil && cmd.ProcessState == nil {
			_ = cmd.Process.Kill()
			_, _ = cmd.Process.Wait()
		}
		_ = ln.Close()
		_ = os.RemoveAll(dir)
	}

	type accepted struct {
		conn net.Conn
		err  error
	}
	ch := make(chan accepted, 1)
	go func() {
		conn, acceptErr := ln.Accept()
		ch <- accepted{conn: conn, err: acceptErr}
	}()
	select {
	case got := <-ch:
		_ = ln.Close()
		if got.err != nil {
			cleanup()
			return nil, func() {}, fmt.Errorf("接受插件连接失败: %w", got.err)
		}
		p.conn = got.conn
		return p, cleanup, nil
	case <-time.After(helloGrace):
		_ = ln.Close()
		cleanup()
		return nil, func() {}, fmt.Errorf("%s 内未收到插件连接（stderr=%s）", helloGrace, stderr.String())
	}
}

// startPlugin 是 startPluginNoFatal 的 Fatal 包装。
func startPlugin(t *testing.T, binary, dataDir string, extraEnv map[string]string) *process {
	t.Helper()
	p, cleanup, err := startPluginNoFatal(binary, dataDir, extraEnv)
	if err != nil {
		t.Fatalf("拉起插件失败: %v", err)
	}
	t.Cleanup(cleanup)
	return p
}

// helloParams 是握手首帧的参数（仅取断言所需字段）。
type helloParams struct {
	PluginID     string   `json:"plugin_id"`
	Version      string   `json:"version"`
	Protocol     string   `json:"protocol"`
	RequiresKore string   `json:"requires_kore"`
	Capabilities []string `json:"capabilities"`
	Token        string   `json:"token,omitempty"`
}

// handshakeErr 扮演内核侧读取 kore.hello 并回 ok 响应（goroutine 安全）。
func (p *process) handshakeErr() (*helloParams, error) {
	_ = p.conn.SetDeadline(time.Now().Add(boundaryTimeout))
	defer func() { _ = p.conn.SetDeadline(time.Time{}) }()
	payload, err := pluginapi.ReadFrame(p.conn, pluginapi.MaxFrameSize)
	if err != nil {
		return nil, fmt.Errorf("读 kore.hello 失败: %w", err)
	}
	env, err := pluginapi.DecodeFrame(payload)
	if err != nil {
		return nil, fmt.Errorf("解码 kore.hello 失败: %w", err)
	}
	req, ok := env.(*pluginapi.Request)
	if !ok || req.Method != "kore.hello" {
		return nil, fmt.Errorf("首帧不是 kore.hello: %T", env)
	}
	var params helloParams
	if err := json.Unmarshal(req.Params, &params); err != nil {
		return nil, fmt.Errorf("解析 kore.hello 参数失败: %w", err)
	}
	response := &pluginapi.Response{
		Type:   pluginapi.TypeResponse,
		ID:     req.ID,
		ReqID:  req.ReqID,
		Result: json.RawMessage(`{"ok":true,"protocol":"` + pluginapi.Protocol + `"}`),
	}
	if err := pluginapi.WriteJSON(p.conn, response); err != nil {
		return nil, fmt.Errorf("回 kore.hello 响应失败: %w", err)
	}
	return &params, nil
}

// handshake 是 handshakeErr 的 Fatal 包装。
func (p *process) handshake(t *testing.T) *helloParams {
	t.Helper()
	params, err := p.handshakeErr()
	if err != nil {
		t.Fatalf("%v", err)
	}
	return params
}

// callErr 发一个业务请求并读回响应；reqID 用于并发场景核对归属。
func (p *process) callErr(method, params, reqID string) (*pluginapi.Response, error) {
	_ = p.conn.SetDeadline(time.Now().Add(boundaryTimeout))
	defer func() { _ = p.conn.SetDeadline(time.Time{}) }()
	request := &pluginapi.Request{
		Type: pluginapi.TypeRequest, ID: "id-" + reqID, ReqID: reqID,
		Method: method, Params: json.RawMessage(params),
	}
	if err := pluginapi.WriteJSON(p.conn, request); err != nil {
		return nil, fmt.Errorf("写 %s 请求失败: %w", method, err)
	}
	payload, err := pluginapi.ReadFrame(p.conn, pluginapi.MaxFrameSize)
	if err != nil {
		return nil, fmt.Errorf("读 %s 响应失败: %w", method, err)
	}
	env, err := pluginapi.DecodeFrame(payload)
	if err != nil {
		return nil, fmt.Errorf("解码 %s 响应失败: %w", method, err)
	}
	response, ok := env.(*pluginapi.Response)
	if !ok {
		return nil, fmt.Errorf("%s 响应帧类型是 %T，不是 response", method, env)
	}
	if response.ReqID != reqID {
		return nil, fmt.Errorf("%s 响应 req_id=%q 与请求 %q 不一致（状态串扰）", method, response.ReqID, reqID)
	}
	return response, nil
}

// call 是 callErr 的 Fatal 包装。
func (p *process) call(t *testing.T, method, params, reqID string) *pluginapi.Response {
	t.Helper()
	response, err := p.callErr(method, params, reqID)
	if err != nil {
		t.Fatalf("%v", err)
	}
	return response
}

// shutdownErr 发 kore.shutdown 并配对读回响应帧，回收进程退出码（goroutine 安全）。
func (p *process) shutdownErr() error {
	_ = p.conn.SetDeadline(time.Now().Add(boundaryTimeout))
	request := &pluginapi.Request{
		Type: pluginapi.TypeRequest, ID: "id-shutdown", ReqID: "r-shutdown",
		Method: "kore.shutdown",
	}
	_ = pluginapi.WriteJSON(p.conn, request)
	_, _ = pluginapi.ReadFrame(p.conn, pluginapi.MaxFrameSize)
	_ = p.conn.SetDeadline(time.Time{})
	_ = p.conn.Close()
	done := make(chan error, 1)
	go func() { done <- p.cmd.Wait() }()
	select {
	case err := <-done:
		p.waitErr = err
		return err
	case <-time.After(boundaryTimeout):
		return fmt.Errorf("插件在 %s 内未退出", boundaryTimeout)
	}
}

// shutdown 是 shutdownErr 的 Fatal 包装。
func (p *process) shutdown(t *testing.T) {
	t.Helper()
	if err := p.shutdownErr(); err != nil {
		t.Fatalf("%v", err)
	}
}

// assertNoDataRace 断言 -race 插桩进程没有报告数据竞争，也没有泄露令牌。
func (p *process) assertNoDataRace(t *testing.T, label string) {
	t.Helper()
	report := p.stderr.String()
	if strings.Contains(report, "DATA RACE") {
		t.Fatalf("%s: 插件报告数据竞争\n%s", label, report)
	}
	if strings.Contains(report, tokenSentinel) {
		t.Fatalf("%s: 插件日志泄露 KORE_PLUGIN_TOKEN", label)
	}
}

// assertNoSecretLeak 断言响应载荷与 stderr 都不含注入令牌或常见凭据键名。
// tokens.json 的设计令牌字段形如 "token":null（CSS 自定义属性占位），不是凭据，不在此列。
func assertNoSecretLeak(t *testing.T, label string, responses []json.RawMessage, p *process) {
	t.Helper()
	for _, raw := range responses {
		text := string(raw)
		if strings.Contains(text, tokenSentinel) {
			t.Fatalf("%s: 方法响应泄露 KORE_PLUGIN_TOKEN: %s", label, text)
		}
		lower := strings.ToLower(text)
		for _, key := range []string{`"token":"`, `"password"`, `"secret"`, `"credential"`, `"access_token"`} {
			if strings.Contains(lower, key) {
				t.Fatalf("%s: 方法响应含凭据字段 %s: %s", label, key, text)
			}
		}
	}
	if strings.Contains(p.stderr.String(), tokenSentinel) {
		t.Fatalf("%s: stderr 泄露 KORE_PLUGIN_TOKEN", label)
	}
}

// decodeResult 把响应载荷解码到显式结构。
func decodeResult(t *testing.T, raw json.RawMessage, out any) {
	t.Helper()
	if err := json.Unmarshal(raw, out); err != nil {
		t.Fatalf("解析响应载荷失败: %v（原始 %s）", err, raw)
	}
}

// healthyDataDir 建一个可写临时数据目录（等价内核按 0700 创建的 KORE_PLUGIN_DATA）。
func healthyDataDir(t *testing.T) string {
	t.Helper()
	dir := filepath.Join(t.TempDir(), "data")
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatalf("建临时数据目录失败: %v", err)
	}
	return dir
}
