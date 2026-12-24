package fault

import (
	"os/exec"
	"syscall"
	"testing"
	"time"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// TestFaultKill 真实 SIGKILL 插件进程：断言进程被信号终止，已建立的 UDS 不再返回响应帧，
// 对应内核侧 E_UPSTREAM（进程崩溃 / 连接中断）语义，不静默成功。
func TestFaultKill(t *testing.T) {
	requireRealFault(t)
	sanityHealthy(t)

	p, cleanup := startPlugin(t, healthyDataDir(t), 0)
	defer cleanup()
	if err := p.handshakeErr(true); err != nil {
		t.Fatalf("握手失败: %v", err)
	}
	if err := p.cmd.Process.Signal(syscall.SIGKILL); err != nil {
		t.Fatalf("发送 SIGKILL 失败: %v", err)
	}
	err := waitExit(t, p.cmd, faultBudget)
	exitErr, ok := err.(*exec.ExitError)
	if !ok {
		t.Fatalf("被 SIGKILL 的进程退出错误类型=%T，期望 *exec.ExitError（err=%v）", err, err)
	}
	if code := exitErr.ExitCode(); code != -1 && code != 137 {
		t.Fatalf("SIGKILL 退出码=%d，期望信号终止（-1/137）", code)
	}

	request := &pluginapi.Request{
		Type: pluginapi.TypeRequest, ID: "id-killed", ReqID: "r-killed",
		Method: "panel-desktop.config.get",
	}
	_ = p.conn.SetDeadline(time.Now().Add(500 * time.Millisecond))
	_ = pluginapi.WriteJSON(p.conn, request)
	_, readErr := pluginapi.ReadFrame(p.conn, pluginapi.MaxFrameSize)
	if readErr == nil {
		t.Fatal("插件被 kill 后仍读到响应帧，违背故障隔离预期")
	}
	if !isTimeoutOrClosed(readErr) {
		t.Fatalf("kill 后读错误非超时/关闭: %v", readErr)
	}
	t.Logf("kill 故障观测: SIGKILL 生效，UDS 读错误=%v → E_UPSTREAM", readErr)
}
