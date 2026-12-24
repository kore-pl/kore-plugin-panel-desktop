package fault

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// TestFaultDiskFullReadOnlyDataDir 把 KORE_PLUGIN_DATA 设为只读（0500），
// 真实 EACCES 写失败（磁盘写失败物理旁证；只读目录非 ENOSPC，按 G-20 磁盘写失败计入）。
// 断言 config.set 回 E_INTERNAL、不静默成功、不落半个文件，进程仍可服务 shutdown。
func TestFaultDiskFullReadOnlyDataDir(t *testing.T) {
	requireRealFault(t)
	if os.Geteuid() == 0 {
		t.Skip("root 不受 DAC 权限位约束，chmod 0500 造不出真实写失败；需非 root 运行")
	}
	sanityHealthy(t)

	dataDir := healthyDataDir(t)
	if err := os.Chmod(dataDir, 0o500); err != nil {
		t.Fatalf("chmod dataDir 0500 失败: %v", err)
	}
	t.Cleanup(func() { _ = os.Chmod(dataDir, 0o700) })

	p, cleanup := startPlugin(t, dataDir, 0)
	defer cleanup()
	if err := p.handshakeErr(true); err != nil {
		t.Fatalf("握手失败: %v", err)
	}
	response, err := p.callMethod("panel-desktop.config.set", `{"theme":"light"}`, "r-disk")
	if err != nil {
		t.Fatalf("写失败场景读取响应失败: %v", err)
	}
	if response.Error == nil {
		t.Fatalf("只读数据目录下 config.set 静默成功: %s", response.Result)
	}
	if response.Error.Code != pluginapi.E_INTERNAL {
		t.Fatalf("错误码=%q 期望 %q（msg=%s）", response.Error.Code, pluginapi.E_INTERNAL, response.Error.Message)
	}
	if !strings.Contains(response.Error.Message, "写入") {
		t.Fatalf("错误信息 %q 缺少写盘失败语义", response.Error.Message)
	}
	if len(response.Result) != 0 && string(response.Result) != "null" {
		t.Fatalf("故障下不应携带结果载荷: %s", response.Result)
	}
	if _, statErr := os.Stat(filepath.Join(dataDir, "config.json")); statErr == nil {
		t.Fatal("写失败后仍留下 config.json（非原子失败）")
	}
	// 进程未崩溃：shutdown 仍可应答。
	p.shutdownWithReply(t)
	t.Logf("磁盘写失败观测: config.set 返回 %s/%s", response.Error.Code, response.Error.Message)
}
