package boundary

import (
	"fmt"
	"os"
	"strings"
	"sync"
	"testing"
)

// 并发（判据① 第 2 类）：真实并发证据 = t.Parallel + go func + sync.Mutex/WaitGroup，
// 并用 -race 插桩二进制（raceBin）跑，断言多实例并发读写不串扰、无数据竞争、无临时文件残留。
//
// panel-desktop 每个进程只有一条顺序 UDS 会话，因此真实并发面是「多实例各自写偏好 +
// 读契约」与「同实例连续写读交替」；这里两层面都覆盖。
func TestBoundaryConcurrencyParallelInstances(t *testing.T) {
	t.Parallel()
	const instances = 6
	const rounds = 8

	var (
		wg   sync.WaitGroup
		mu   sync.Mutex
		errs []string
	)
	fail := func(msg string) {
		mu.Lock()
		defer mu.Unlock()
		errs = append(errs, msg)
	}

	for i := 0; i < instances; i++ {
		i := i
		wg.Add(1)
		go func() {
			defer wg.Done()
			dataDir := healthyDataDir(t)
			p, cleanup, err := startPluginNoFatal(raceBin, dataDir, nil)
			if err != nil {
				fail(fmt.Sprintf("实例 %d 启动失败: %v", i, err))
				return
			}
			defer cleanup()
			if _, err := p.handshakeErr(); err != nil {
				fail(fmt.Sprintf("实例 %d 握手失败: %v", i, err))
				return
			}
			for round := 0; round < rounds; round++ {
				theme := "dark"
				density := "comfortable"
				if round%2 == 1 {
					theme = "light"
					density = "compact"
				}
				params := fmt.Sprintf(`{"theme":%q,"density":%q}`, theme, density)
				reqID := fmt.Sprintf("r-conc-%d-%d", i, round)
				resp, err := p.callErr("panel-desktop.config.set", params, reqID)
				if err != nil {
					fail(fmt.Sprintf("实例 %d 第 %d 轮 config.set 失败: %v", i, round, err))
					return
				}
				if resp.Error != nil {
					fail(fmt.Sprintf("实例 %d 第 %d 轮 config.set 报错: %s %s",
						i, round, resp.Error.Code, resp.Error.Message))
					return
				}
				if !strings.Contains(string(resp.Result), theme) || !strings.Contains(string(resp.Result), density) {
					fail(fmt.Sprintf("实例 %d 第 %d 轮结果串扰: %s", i, round, resp.Result))
					return
				}
				health, err := p.callErr("panel-desktop.health", "", reqID+"-health")
				if err != nil || health.Error != nil || !strings.Contains(string(health.Result), `"status":"ready"`) {
					fail(fmt.Sprintf("实例 %d 第 %d 轮 health 异常: err=%v resp=%+v", i, round, err, health))
					return
				}
			}
			if err := p.shutdownErr(); err != nil {
				fail(fmt.Sprintf("实例 %d 非优雅退出: %v（stderr=%s）", i, err, p.stderr.String()))
				return
			}
			if strings.Contains(p.stderr.String(), "DATA RACE") {
				fail(fmt.Sprintf("实例 %d 报告数据竞争:\n%s", i, p.stderr.String()))
			}
			if strings.Contains(p.stderr.String(), tokenSentinel) {
				fail(fmt.Sprintf("实例 %d 日志泄露令牌", i))
			}
			entries, err := os.ReadDir(dataDir)
			if err != nil {
				fail(fmt.Sprintf("实例 %d 读数据目录失败: %v", i, err))
				return
			}
			for _, entry := range entries {
				if strings.HasSuffix(entry.Name(), ".tmp") {
					fail(fmt.Sprintf("实例 %d 遗留临时文件: %s", i, entry.Name()))
				}
			}
		}()
	}
	wg.Wait()

	if len(errs) > 0 {
		t.Fatalf("并发 %d 实例（每实例 %d 轮）失败 %d 项:\n%s",
			instances, rounds, len(errs), strings.Join(errs, "\n"))
	}
	t.Logf("并发实例=%d，每实例轮次=%d，-race 插桩进程零竞争", instances, rounds)
}
