// Package fault 是 panel-desktop 的四类故障注入用例（G-20 判据②）。
//
// 全部用例黑盒拉真实二进制、走真实 UDS 与 kore.plugin.v1 帧协议，从进程外部注入：
//   - kill      : 真实 SIGKILL 进程，断言连接断、无响应（E_UPSTREAM 语义）
//   - timeout   : 内核不回 kore.hello，插件在 2s 握手预算内失败退出
//   - diskfull  : KORE_PLUGIN_DATA 只读（真实 EACCES 写失败旁证），config.set 回 E_INTERNAL
//   - cgroup    : ulimit -v 收紧地址空间，进程在预算内失败退出而非静默成功
//
// 串行纪律（kore/AGENTS.md §4）：真实故障注入由 KORE_REAL_FAULT=1 门控；
// 未开启时 `go test ./tests/fault/...` 打印显式 [SKIP] 原因后跳过，默认路径不触发真实故障。
// 真实验收须经 kore/scripts/fault-oom-run.sh 串行执行，不并发直跑。
package fault

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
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
	// realFaultGate 是真实故障套件的环境门控。
	realFaultGate = "KORE_REAL_FAULT"
	// faultBudget 是单类故障测试的整体超时预算。
	faultBudget = 10 * time.Second
	// helloGrace 覆盖 2s 握手超时 + 启动余量。
	helloGrace = 6 * time.Second
)

var binaryPath string

// TestMain 从当前源码构建一次真二进制，供全部故障用例复用。
func TestMain(m *testing.M) {
	code := func() int {
		dir, err := os.Getwd()
		if err != nil {
			fmt.Fprintf(os.Stderr, "取工作目录失败: %v\n", err)
			return 1
		}
		root := ""
		for i := 0; i < 8; i++ {
			if _, statErr := os.Stat(filepath.Join(dir, "go.mod")); statErr == nil {
				root = dir
				break
			}
			parent := filepath.Dir(dir)
			if parent == dir {
				break
			}
			dir = parent
		}
		if root == "" {
			fmt.Fprintln(os.Stderr, "未找到仓根（含 go.mod）")
			return 1
		}
		outDir, err := os.MkdirTemp("", "kore-panel-desktop-fault-")
		if err != nil {
			fmt.Fprintf(os.Stderr, "建临时构建目录失败: %v\n", err)
			return 1
		}
		defer func() { _ = os.RemoveAll(outDir) }()
		built := filepath.Join(outDir, "panel-desktop")
		cmd := exec.Command("go", "build", "-trimpath", "-buildvcs=false", "-o", built, ".")
		cmd.Dir = root
		cmd.Env = append(os.Environ(), "CGO_ENABLED=0", "GOWORK=off")
		if out, buildErr := cmd.CombinedOutput(); buildErr != nil {
			fmt.Fprintf(os.Stderr, "构建 panel-desktop 失败: %v\n%s\n", buildErr, out)
			return 1
		}
		binaryPath = built
		return m.Run()
	}()
	os.Exit(code)
}

// requireRealFault 检查串行门控；未开启时打印显式 skip 原因（默认输出可见）。
func requireRealFault(t *testing.T) {
	t.Helper()
	if os.Getenv(realFaultGate) == "1" {
		return
	}
	reason := fmt.Sprintf("串行门控未开启：仅 %s=1 运行真实故障注入；当前 %s=%q（默认 go test 走 skip 路径，不触发真实 kill/超时/写失败/资源限制）",
		realFaultGate, realFaultGate, os.Getenv(realFaultGate))
	fmt.Printf("[SKIP] %s: %s\n", t.Name(), reason)
	t.Skip(reason)
}

// syncBuffer 是并发安全的 stderr 收集器。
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
	cmd    *exec.Cmd
	conn   net.Conn
	stderr *syncBuffer
}

// startPlugin 在临时 UDS 上拉起真实插件；dataDir 非空时注入 KORE_PLUGIN_DATA，
// memLimitKB>0 时用 sh -c 'ulimit -v' 限制子进程地址空间（不污染测试进程）。
func startPlugin(t *testing.T, dataDir string, memLimitKB int) (*process, func()) {
	t.Helper()
	dir := t.TempDir()
	sock := filepath.Join(dir, "kore.sock")
	ln, err := net.Listen("unix", sock)
	if err != nil {
		t.Fatalf("监听临时 UDS 失败: %v", err)
	}
	var cmd *exec.Cmd
	if memLimitKB > 0 {
		cmd = exec.Command("sh", "-c", fmt.Sprintf("ulimit -v %d; exec \"$0\"", memLimitKB), binaryPath)
	} else {
		cmd = exec.Command(binaryPath)
	}
	merged := map[string]string{}
	for _, kv := range os.Environ() {
		if key, value, ok := strings.Cut(kv, "="); ok {
			merged[key] = value
		}
	}
	merged["KORE_PLUGIN_SOCK"] = sock
	merged["KORE_PLUGIN_ID"] = "panel-desktop"
	merged["KORE_LOG_LEVEL"] = "error"
	if dataDir != "" {
		merged["KORE_PLUGIN_DATA"] = dataDir
	} else {
		delete(merged, "KORE_PLUGIN_DATA")
	}
	cmd.Env = make([]string, 0, len(merged))
	for key, value := range merged {
		cmd.Env = append(cmd.Env, key+"="+value)
	}
	stderr := &syncBuffer{}
	cmd.Stderr = stderr
	if err := cmd.Start(); err != nil {
		_ = ln.Close()
		t.Fatalf("启动插件失败: %v", err)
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
			t.Fatalf("接受插件连接失败: %v", got.err)
		}
		p.conn = got.conn
		return p, cleanup
	case <-time.After(helloGrace):
		_ = ln.Close()
		cleanup()
		t.Fatalf("%s 内未收到插件连接（stderr=%s）", helloGrace, stderr.String())
		return nil, func() {}
	}
}

// handshakeErr 扮演内核完成握手；传 reply=false 时不回响应（用于超时注入）。
func (p *process) handshakeErr(reply bool) error {
	_ = p.conn.SetDeadline(time.Now().Add(faultBudget))
	defer func() { _ = p.conn.SetDeadline(time.Time{}) }()
	payload, err := pluginapi.ReadFrame(p.conn, pluginapi.MaxFrameSize)
	if err != nil {
		return fmt.Errorf("读 kore.hello 失败: %w", err)
	}
	env, err := pluginapi.DecodeFrame(payload)
	if err != nil {
		return fmt.Errorf("解码 kore.hello 失败: %w", err)
	}
	req, ok := env.(*pluginapi.Request)
	if !ok || req.Method != "kore.hello" {
		return fmt.Errorf("首帧不是 kore.hello: %T", env)
	}
	if !reply {
		return nil
	}
	response := &pluginapi.Response{
		Type:   pluginapi.TypeResponse,
		ID:     req.ID,
		ReqID:  req.ReqID,
		Result: json.RawMessage(`{"ok":true,"protocol":"` + pluginapi.Protocol + `"}`),
	}
	if err := pluginapi.WriteJSON(p.conn, response); err != nil {
		return fmt.Errorf("回 kore.hello 响应失败: %w", err)
	}
	return nil
}

// callMethod 发一个请求并读回响应帧。
func (p *process) callMethod(method, params, reqID string) (*pluginapi.Response, error) {
	_ = p.conn.SetDeadline(time.Now().Add(faultBudget))
	defer func() { _ = p.conn.SetDeadline(time.Time{}) }()
	request := &pluginapi.Request{
		Type: pluginapi.TypeRequest, ID: "id-" + reqID, ReqID: reqID,
		Method: method, Params: json.RawMessage(params),
	}
	if err := pluginapi.WriteJSON(p.conn, request); err != nil {
		return nil, err
	}
	payload, err := pluginapi.ReadFrame(p.conn, pluginapi.MaxFrameSize)
	if err != nil {
		return nil, err
	}
	env, err := pluginapi.DecodeFrame(payload)
	if err != nil {
		return nil, err
	}
	response, ok := env.(*pluginapi.Response)
	if !ok {
		return nil, fmt.Errorf("%s 响应帧类型是 %T", method, env)
	}
	return response, nil
}

// shutdownWithReply 发 kore.shutdown 并配对读回响应帧，避免写阻塞掩盖真实退出路径。
func (p *process) shutdownWithReply(t *testing.T) {
	t.Helper()
	_ = p.conn.SetDeadline(time.Now().Add(faultBudget))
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
		if err != nil {
			t.Fatalf("优雅退出失败: %v（stderr=%s）", err, p.stderr.String())
		}
	case <-time.After(faultBudget):
		t.Fatalf("插件在 %s 内未退出", faultBudget)
	}
}

// waitExit 在预算内回收进程退出错误。
func waitExit(t *testing.T, cmd *exec.Cmd, budget time.Duration) error {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), budget)
	defer cancel()
	done := make(chan error, 1)
	go func() { done <- cmd.Wait() }()
	select {
	case err := <-done:
		return err
	case <-ctx.Done():
		_ = cmd.Process.Kill()
		t.Fatalf("进程在 %s 内未退出（挂起）", budget)
		return nil
	}
}

// isTimeoutOrClosed 判断连接读错误是否为超时或关闭（E_UPSTREAM 可观测表现）。
func isTimeoutOrClosed(err error) bool {
	if err == nil {
		return false
	}
	var netErr net.Error
	if errors.As(err, &netErr) && netErr.Timeout() {
		return true
	}
	return strings.Contains(strings.ToLower(err.Error()), "closed") ||
		strings.Contains(strings.ToLower(err.Error()), "eof") ||
		strings.Contains(strings.ToLower(err.Error()), "broken pipe") ||
		strings.Contains(strings.ToLower(err.Error()), "reset by peer")
}

// healthyDataDir 建一个 0700 可写数据目录。
func healthyDataDir(t *testing.T) string {
	t.Helper()
	dir := filepath.Join(t.TempDir(), "data")
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatalf("建临时数据目录失败: %v", err)
	}
	return dir
}

// sanityHealthy 是全部故障用例的反证基线：同一二进制在健康环境下能完成握手与调用。
func sanityHealthy(t *testing.T) {
	t.Helper()
	p, cleanup := startPlugin(t, healthyDataDir(t), 0)
	defer cleanup()
	if err := p.handshakeErr(true); err != nil {
		t.Fatalf("对照组握手失败: %v", err)
	}
	response, err := p.callMethod("panel-desktop.manifest", "", "r-sanity")
	if err != nil || response.Error != nil {
		t.Fatalf("对照组 manifest 失败: err=%v resp=%+v", err, response)
	}
	p.shutdownWithReply(t)
}
