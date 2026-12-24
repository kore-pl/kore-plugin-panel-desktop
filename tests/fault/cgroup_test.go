package fault

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

// cgroupMemLimitKB 是受限地址空间上限（32 MiB），等价 cgroup 内存超限的进程侧表现；
// 不依赖 root、不写 /sys/fs/cgroup，用 ulimit -v 在子进程施加限制，不会 OOM 宿主。
const cgroupMemLimitKB = 32 * 1024

// TestFaultCgroupMemoryLimit 断言地址空间不足时插件在预算内失败退出，
// 不静默成功、不永久挂起；对照组证明无限制时二进制正常服务。
func TestFaultCgroupMemoryLimit(t *testing.T) {
	requireRealFault(t)
	sanityHealthy(t)

	sockDir := t.TempDir()
	cmd := exec.Command("sh", "-c", "ulimit -v 32768; exec \"$0\"", binaryPath)
	cmd.Env = append(os.Environ(),
		"GOWORK=off",
		"KORE_PLUGIN_SOCK="+filepath.Join(sockDir, "kore.sock"),
		"KORE_PLUGIN_ID=panel-desktop",
		"KORE_PLUGIN_DATA="+healthyDataDir(t),
		"KORE_LOG_LEVEL=error")
	var stderr strings.Builder
	cmd.Stderr = &stderr
	if err := cmd.Start(); err != nil {
		t.Fatalf("启动受限插件失败: %v", err)
	}
	defer func() {
		if cmd.Process != nil && cmd.ProcessState == nil {
			_ = cmd.Process.Kill()
			_, _ = cmd.Process.Wait()
		}
	}()
	ctx, cancel := context.WithTimeout(context.Background(), faultBudget)
	defer cancel()
	done := make(chan error, 1)
	go func() { done <- cmd.Wait() }()
	select {
	case err := <-done:
		if err == nil {
			t.Fatal("地址空间受限的插件不应正常退出（静默成功）")
		}
		if stderr.Len() == 0 {
			t.Log("受限进程在 Go 运行时初始化前退出，无 stderr 输出（按预算 fail-closed）")
		}
	case <-ctx.Done():
		_ = cmd.Process.Kill()
		t.Fatalf("地址空间受限后 %s 内未退出（挂起）", faultBudget)
	}
	t.Log("cgroup 故障观测: 受限进程按预算失败退出 → E_UPSTREAM")
}
