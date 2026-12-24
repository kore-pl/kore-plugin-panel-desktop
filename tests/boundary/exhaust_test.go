package boundary

import (
	"context"
	"encoding/json"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// 资源耗尽（判据① 第 4 类）：磁盘写失败（数据目录不是目录 / 不可写）与
// ulimit -v 收紧地址空间（资源耗尽的进程侧表现）。
//
// 断言口径：资源不足必须回明确错误码或按预算失败退出，绝不静默成功、
// 绝不 panic、绝不留下半个偏好文件；对照组证明同一二进制在健康环境下可服务。
func TestBoundaryExhaustDataDirNotDirectory(t *testing.T) {
	t.Parallel()
	blocked := filepath.Join(t.TempDir(), "not-a-dir")
	if err := os.WriteFile(blocked, []byte("occupied"), 0o600); err != nil {
		t.Fatalf("创建普通文件失败: %v", err)
	}
	p := startPlugin(t, plainBin, blocked, nil)
	p.handshake(t)

	for _, method := range []string{"panel-desktop.config.get", "panel-desktop.config.set"} {
		response := p.call(t, method, `{"theme":"light"}`, "r-exhaust-"+method)
		if response.Error == nil {
			t.Fatalf("数据目录不可用时 %s 静默成功: %s", method, response.Result)
		}
		if response.Error.Code != pluginapi.E_INTERNAL {
			t.Fatalf("%s 错误码=%q 期望 %q（msg=%s）",
				method, response.Error.Code, pluginapi.E_INTERNAL, response.Error.Message)
		}
		if !strings.Contains(response.Error.Message, "权限") {
			t.Fatalf("%s 错误文案缺少可操作线索: %q", method, response.Error.Message)
		}
	}
	health := p.call(t, "panel-desktop.health", "", "r-exhaust-health")
	if health.Error != nil {
		t.Fatalf("health 不应因数据目录不可用报错: %s", health.Error.Message)
	}
	var result struct {
		DataDirReady bool `json:"data_dir_ready"`
	}
	decodeResult(t, health.Result, &result)
	if result.DataDirReady {
		t.Fatal("数据目录不是目录时 health 误报 data_dir_ready=true")
	}
	// 不污染宿主：普通文件内容未变。
	content, err := os.ReadFile(blocked)
	if err != nil || string(content) != "occupied" {
		t.Fatalf("数据目录占位文件被改写: content=%q err=%v", content, err)
	}
	p.shutdown(t)
	assertNoSecretLeak(t, "exhaust-datadir", []json.RawMessage{health.Result}, p)
	p.assertNoDataRace(t, "exhaust-datadir")
}

// TestBoundaryExhaustAddressSpace 用 ulimit -v 32 MiB 制造地址空间耗尽，
// 断言插件在预算内失败退出、不永久挂起；对照组证明二进制本身可正常握手。
func TestBoundaryExhaustAddressSpace(t *testing.T) {
	control := startPlugin(t, plainBin, healthyDataDir(t), nil)
	control.handshake(t)
	control.shutdown(t)

	sockDir := t.TempDir()
	sock := filepath.Join(sockDir, "kore.sock")
	ln, err := net.Listen("unix", sock)
	if err != nil {
		t.Fatalf("监听临时 UDS 失败: %v", err)
	}
	defer func() { _ = ln.Close() }()

	cmd := exec.Command("sh", "-c", `ulimit -v 32768; exec "$0"`, plainBin)
	cmd.Env = append(os.Environ(),
		"GOWORK=off", "KORE_PLUGIN_SOCK="+sock, "KORE_PLUGIN_ID=panel-desktop",
		"KORE_PLUGIN_DATA="+healthyDataDir(t), "KORE_LOG_LEVEL=error")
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

	ctx, cancel := context.WithTimeout(context.Background(), 6*time.Second)
	defer cancel()
	done := make(chan error, 1)
	go func() { done <- cmd.Wait() }()
	select {
	case err := <-done:
		if err == nil {
			t.Fatal("地址空间耗尽的插件不应正常退出（静默成功）")
		}
		if stderr.Len() == 0 {
			t.Log("受限进程在 Go 运行时初始化前退出，无 stderr 输出（按预算 fail-closed）")
		}
	case <-ctx.Done():
		_ = cmd.Process.Kill()
		t.Fatalf("地址空间耗尽后 %s 内未退出（疑似挂起）", 6*time.Second)
	}
	t.Logf("资源耗尽观测: 受限进程按预算失败退出（stderr 首行=%s）",
		strings.SplitN(strings.TrimSpace(stderr.String()), "\n", 2)[0])
}
