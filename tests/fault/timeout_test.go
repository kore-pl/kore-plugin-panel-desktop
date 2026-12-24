package fault

import (
	"os/exec"
	"testing"
)

// TestFaultTimeout 内核接受连接却不回 kore.hello 响应：插件必须在 2s 握手预算内
// 以退出码 1 失败退出（fail-closed），不永久挂起、不静默成功。
// 对照组先证明正常握手下进程持续服务。
func TestFaultTimeout(t *testing.T) {
	requireRealFault(t)
	sanityHealthy(t)

	p, cleanup := startPlugin(t, healthyDataDir(t), 0)
	defer cleanup()
	// reply=false：只读 kore.hello，不回握手响应。
	if err := p.handshakeErr(false); err != nil {
		t.Fatalf("读握手请求失败: %v", err)
	}
	err := waitExit(t, p.cmd, helloGrace)
	exitErr, ok := err.(*exec.ExitError)
	if !ok {
		t.Fatalf("握手超时退出错误类型=%T，期望 *exec.ExitError（err=%v）", err, err)
	}
	if code := exitErr.ExitCode(); code != 1 {
		t.Fatalf("握手超时退出码=%d，期望 1（E_UPSTREAM 语义）", code)
	}
	t.Log("timeout 故障观测: 无 kore.hello 响应时插件 2s 内退出码 1 → E_UPSTREAM")
}
