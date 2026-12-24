package boundary

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// 权限（判据① 第 3 类）：只读数据目录 / 未配置数据目录的边界拒绝。
//
// 造真实 DAC 权限不足：把 KORE_PLUGIN_DATA chmod 0500（属主仅可读/遍历，不可写）；
// 非 root 下 os.CreateTemp 必得 EACCES。root 不受权限位约束时显式 Skip 并说明原因——
// 这是唯一允许的 Skip，它证明「测不了」，不是「不想测」。
// 断言：明确 E_INTERNAL + 可操作权限文案，不 panic、不静默成功、不落半个文件；
// 权限恢复后可继续写入；未配置 KORE_PLUGIN_DATA 时 E_UNSUPPORTED（不落宿主路径）。
func TestBoundaryPermissionReadOnlyDataDir(t *testing.T) {
	t.Parallel()
	if os.Geteuid() == 0 {
		t.Skip("root 不受 DAC 权限位约束，chmod 0500 造不出 EACCES；需非 root 运行")
	}
	dataDir := healthyDataDir(t)
	p := startPlugin(t, plainBin, dataDir, nil)
	p.handshake(t)

	// 反证：权限收紧前写入成功。
	ok := p.call(t, "panel-desktop.config.set", `{"theme":"light"}`, "r-perm-ok")
	if ok.Error != nil {
		t.Fatalf("收紧张紧前 config.set 意外失败: %s %s", ok.Error.Code, ok.Error.Message)
	}

	if err := os.Chmod(dataDir, 0o500); err != nil {
		t.Fatalf("chmod dataDir 0500 失败: %v", err)
	}
	t.Cleanup(func() { _ = os.Chmod(dataDir, 0o700) })

	response := p.call(t, "panel-desktop.config.set", `{"theme":"dark"}`, "r-perm-denied")
	if response.Error == nil {
		t.Fatalf("数据目录只读时 config.set 静默成功: %s", response.Result)
	}
	if response.Error.Code != pluginapi.E_INTERNAL {
		t.Fatalf("权限失败错误码=%q 期望 %q（msg=%s）",
			response.Error.Code, pluginapi.E_INTERNAL, response.Error.Message)
	}
	if !strings.Contains(response.Error.Message, "写入") || !strings.Contains(response.Error.Message, "临时文件") {
		t.Fatalf("权限错误文案缺少可操作线索: %q", response.Error.Message)
	}
	// 已有偏好文件内容未被破坏（fail-closed，不半写）。
	content, err := os.ReadFile(filepath.Join(dataDir, configFileName))
	if err != nil {
		t.Fatalf("读既有偏好文件失败: %v", err)
	}
	if !strings.Contains(string(content), "light") {
		t.Fatalf("只读失败破坏了既有偏好: %s", content)
	}

	// 进程没有被权限错误打崩，仍可服务 kore.ping。
	ping := p.call(t, "kore.ping", "", "r-perm-ping")
	if ping.Error != nil {
		t.Fatalf("权限失败后进程不再服务: %s", ping.Error.Message)
	}

	// 权限恢复后必须能继续写入。
	if err := os.Chmod(dataDir, 0o700); err != nil {
		t.Fatalf("恢复 dataDir 权限失败: %v", err)
	}
	recovered := p.call(t, "panel-desktop.config.set", `{"theme":"dark"}`, "r-perm-recover")
	if recovered.Error != nil {
		t.Fatalf("权限恢复后 config.set 仍失败: %s %s", recovered.Error.Code, recovered.Error.Message)
	}
	p.shutdown(t)
	p.assertNoDataRace(t, "permission-readonly-datadir")
}

// TestBoundaryPermissionMissingDataDir 断言未注入 KORE_PLUGIN_DATA 时写方法 fail-closed。
func TestBoundaryPermissionMissingDataDir(t *testing.T) {
	t.Parallel()
	p := startPlugin(t, plainBin, "", nil)
	hello := p.handshake(t)
	if hello.Token != tokenSentinel {
		t.Fatal("握手未携带审计令牌")
	}
	for _, method := range []string{"panel-desktop.config.get", "panel-desktop.config.set"} {
		response := p.call(t, method, `{"theme":"light"}`, "r-no-data-"+method)
		if response.Error == nil {
			t.Fatalf("%s 在无数据目录时静默成功: %s", method, response.Result)
		}
		if response.Error.Code != pluginapi.E_UNSUPPORTED {
			t.Fatalf("%s 错误码=%q 期望 %q（msg=%s）",
				method, response.Error.Code, pluginapi.E_UNSUPPORTED, response.Error.Message)
		}
		if !strings.Contains(response.Error.Message, "数据目录") {
			t.Fatalf("%s 错误文案缺少可操作提示: %q", method, response.Error.Message)
		}
	}
	health := p.call(t, "panel-desktop.health", "", "r-no-data-health")
	if health.Error != nil {
		t.Fatalf("health 不应因无数据目录报错: %s", health.Error.Message)
	}
	var result struct {
		DataDirReady bool `json:"data_dir_ready"`
	}
	decodeResult(t, health.Result, &result)
	if result.DataDirReady {
		t.Fatal("health 误报 data_dir_ready=true")
	}
	p.shutdown(t)
	assertNoSecretLeak(t, "permission-missing-datadir", []json.RawMessage{health.Result}, p)
	p.assertNoDataRace(t, "permission-missing-datadir")
}

const configFileName = "config.json"
