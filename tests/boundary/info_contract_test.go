package boundary

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"testing"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// infoContract 是 info.json 中本用例断言的显式字段集（G-24：不逃逸到 map[string]any）。
type infoContract struct {
	ID           string   `json:"id"`
	Name         string   `json:"name"`
	Version      string   `json:"version"`
	Protocol     string   `json:"protocol"`
	RequiresKore string   `json:"requires_kore"`
	Lifecycle    string   `json:"lifecycle"`
	DepthLevel   string   `json:"depth_level"`
	Entry        string   `json:"entry"`
	Capabilities []string `json:"capabilities"`
	Triggers     []string `json:"triggers"`
	RequiresRoot bool     `json:"requires_root"`
}

// manifestContract 是 manifest.json 的握手字段集。
type manifestContract struct {
	ID           string   `json:"id"`
	Version      string   `json:"version"`
	Protocol     string   `json:"protocol"`
	RequiresKore string   `json:"requires_kore"`
	Capabilities []string `json:"capabilities"`
}

// readJSON 读取仓内 JSON 文档到显式结构。
func readJSON(t *testing.T, rel string, out any) {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(rootDir, rel))
	if err != nil {
		t.Fatalf("读取 %s 失败: %v", rel, err)
	}
	if err := json.Unmarshal(data, out); err != nil {
		t.Fatalf("解析 %s 失败: %v", rel, err)
	}
}

// assertRequiresKoreUpperBound 校验内核版本区间：下界 >=0.1.20，上界精确 <0.3.0，
// 并说明 0.2.0 内核被接受、0.3.0 被拒绝。
func assertRequiresKoreUpperBound(t *testing.T, constraint string) {
	t.Helper()
	fields := strings.Fields(constraint)
	if len(fields) != 2 {
		t.Fatalf("requires_kore=%q 应为两段区间（下界 + 上界）", constraint)
	}
	if fields[0] != ">=0.1.20" {
		t.Fatalf("requires_kore 下界=%q，期望 >=0.1.20", fields[0])
	}
	if fields[1] != "<0.3.0" {
		t.Fatalf("requires_kore 上界=%q，期望 <0.3.0（兼容内核 0.2.0 而不跨 0.3.0）", fields[1])
	}
	parse := func(v string) [3]int {
		parts := strings.Split(v, ".")
		if len(parts) != 3 {
			t.Fatalf("版本号 %q 不是 x.y.z", v)
		}
		var out [3]int
		for i, part := range parts {
			n, convErr := strconv.Atoi(part)
			if convErr != nil || n < 0 {
				t.Fatalf("版本号 %q 段 %q 非法: %v", v, part, convErr)
			}
			out[i] = n
		}
		return out
	}
	cmp := func(a, b [3]int) int {
		for i := range a {
			if a[i] != b[i] {
				if a[i] < b[i] {
					return -1
				}
				return 1
			}
		}
		return 0
	}
	lower, upper := parse("0.1.20"), parse("0.3.0")
	for _, accepted := range []string{"0.1.20", "0.2.0", "0.2.9"} {
		if cmp(parse(accepted), lower) < 0 || cmp(parse(accepted), upper) >= 0 {
			t.Fatalf("约束 %q 应接受内核 %s", constraint, accepted)
		}
	}
	if cmp(parse("0.3.0"), upper) < 0 || cmp(parse("0.1.19"), lower) >= 0 {
		t.Fatalf("约束 %q 不应接受 0.3.0 或 0.1.19", constraint)
	}
}

// TestBoundaryInfoJSONContract 断言 info.json / manifest.json 契约形状与真实握手参数一致。
func TestBoundaryInfoJSONContract(t *testing.T) {
	t.Parallel()
	var info infoContract
	readJSON(t, "info.json", &info)
	var manifest manifestContract
	readJSON(t, "manifest.json", &manifest)

	if info.ID != "panel-desktop" {
		t.Fatalf("info.json.id=%q，期望 panel-desktop", info.ID)
	}
	if info.Version != "0.1.1" {
		t.Fatalf("info.json.version=%q，期望 0.1.1（与已发布索引一致）", info.Version)
	}
	if info.Protocol != pluginapi.Protocol {
		t.Fatalf("info.json.protocol=%q，期望 %q", info.Protocol, pluginapi.Protocol)
	}
	if info.DepthLevel != "production" {
		t.Fatalf("info.json.depth_level=%q，期望 production（不得降级规避 G-20）", info.DepthLevel)
	}
	if info.Lifecycle != "lazy" || info.Entry != "bin/panel-desktop" || info.RequiresRoot {
		t.Fatalf("info.json 运行形态不符: lifecycle=%q entry=%q requires_root=%v",
			info.Lifecycle, info.Entry, info.RequiresRoot)
	}
	assertRequiresKoreUpperBound(t, info.RequiresKore)

	// 能力仅自有：不得出现内核 6 个特权能力或其它插件能力。
	wantCaps := []string{"panel-desktop:ui"}
	if !reflect.DeepEqual(info.Capabilities, wantCaps) {
		t.Fatalf("info.json.capabilities=%v，期望仅 %v", info.Capabilities, wantCaps)
	}
	for _, prefix := range []string{"system:", "net:", "proc:", "panel-web:"} {
		for _, cap := range info.Capabilities {
			if strings.HasPrefix(cap, prefix) {
				t.Fatalf("capabilities 越界声明 %q（前缀 %q）", cap, prefix)
			}
		}
	}

	// manifest 五个握手键必须与 info.json 逐字一致。
	if manifest.ID != info.ID || manifest.Version != info.Version ||
		manifest.Protocol != info.Protocol || manifest.RequiresKore != info.RequiresKore ||
		!reflect.DeepEqual(manifest.Capabilities, info.Capabilities) {
		t.Fatalf("manifest.json 与 info.json 握手字段漂移: manifest=%+v info=%+v", manifest, info)
	}

	// 真实进程握手参数必须与 info.json/manifest.json 一致，令牌只随 hello 上报。
	p := startPlugin(t, plainBin, healthyDataDir(t), nil)
	hello := p.handshake(t)
	if hello.PluginID != info.ID || hello.Version != info.Version ||
		hello.Protocol != pluginapi.Protocol || hello.RequiresKore != info.RequiresKore ||
		!reflect.DeepEqual(hello.Capabilities, wantCaps) {
		t.Fatalf("kore.hello 参数与契约不一致: %+v", hello)
	}
	if hello.Token != tokenSentinel {
		t.Fatalf("kore.hello 未携带注入令牌（审计关联缺失）")
	}

	// info.json.triggers 与方法面逐条对应（真实调用无 E_NOTFOUND）。
	wantTriggers := []string{
		"manifest", "tokens", "messages", "config.get", "config.set", "health", "client.info",
	}
	var gotTriggers []string
	for _, trigger := range info.Triggers {
		action, ok := strings.CutPrefix(trigger, "invoke:")
		if !ok {
			t.Fatalf("info.json.triggers 项 %q 不是 invoke:<action>", trigger)
		}
		gotTriggers = append(gotTriggers, action)
	}
	if !reflect.DeepEqual(gotTriggers, wantTriggers) {
		t.Fatalf("triggers=%v，期望 %v", gotTriggers, wantTriggers)
	}
	for _, action := range wantTriggers {
		response := p.call(t, "panel-desktop."+action, `{}`, "r-trigger-"+action)
		if response.Error != nil {
			t.Fatalf("panel-desktop.%s 意外失败: %s %s", action, response.Error.Code, response.Error.Message)
		}
	}
	p.shutdown(t)
	p.assertNoDataRace(t, "info-json-contract")
}
