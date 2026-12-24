package main

import (
	"encoding/json"
	"os"
	"regexp"
	"slices"
	"strings"
	"testing"

	"github.com/pengtang1024/kore/pkg/pluginapi"
	"github.com/pengtang1024/kore/pkg/pluginapi/pluginapitest"
)

// infoDocument 是 info.json 中本仓测试关心的字段。
type infoDocument struct {
	ID              string   `json:"id"`
	Name            string   `json:"name"`
	Version         string   `json:"version"`
	Protocol        string   `json:"protocol"`
	RequiresKore    string   `json:"requires_kore"`
	Lifecycle       string   `json:"lifecycle"`
	IdleTimeoutS    int      `json:"idle_timeout_s"`
	Entry           string   `json:"entry"`
	Capabilities    []string `json:"capabilities"`
	Triggers        []string `json:"triggers"`
	DependsOn       []string `json:"depends_on"`
	Conflicts       []string `json:"conflicts"`
	ScenarioTags    []string `json:"scenario_tags"`
	SizeBytes       int      `json:"size_bytes"`
	DepthLevel      string   `json:"depth_level"`
	RequiresRoot    bool     `json:"requires_root"`
	StoreVisibility string   `json:"store_visibility"`
	Resources       struct {
		MemoryMB int    `json:"memory_mb"`
		CPUQuota string `json:"cpu_quota"`
		PidsMax  int    `json:"pids_max"`
	} `json:"resources"`
	Web *struct {
		Entry string `json:"entry"`
	} `json:"web"`
}

// readInfo 解析 info.json。
func readInfo(t *testing.T) infoDocument {
	t.Helper()
	data, err := os.ReadFile("info.json")
	if err != nil {
		t.Fatalf("读取 info.json: %v", err)
	}
	var info infoDocument
	if err := json.Unmarshal(data, &info); err != nil {
		t.Fatalf("解析 info.json: %v", err)
	}
	return info
}

// TestInfoJSON 用公开 SDK 自检 info.json 的能力 / 方法级能力 / root 声明。
func TestInfoJSON(t *testing.T) {
	pluginapitest.CheckInfoJSON(t, "info.json")
}

// TestInfoJSONShape 校验 ADR-0081 §4.1.1 的字段值与协议 §3.1 的取值区间。
func TestInfoJSONShape(t *testing.T) {
	info := readInfo(t)
	if info.ID != "panel-desktop" {
		t.Fatalf("id = %q", info.ID)
	}
	if !regexp.MustCompile(`^[a-z][a-z0-9-]*$`).MatchString(info.ID) {
		t.Fatalf("id %q 不匹配协议正则", info.ID)
	}
	if info.Name != "桌面管理面板" {
		t.Fatalf("name = %q", info.Name)
	}
	if !regexp.MustCompile(`^\d+\.\d+\.\d+$`).MatchString(info.Version) {
		t.Fatalf("version = %q，必须是 SemVer", info.Version)
	}
	if info.Protocol != pluginapi.Protocol {
		t.Fatalf("protocol = %q，期望 %q", info.Protocol, pluginapi.Protocol)
	}
	if info.RequiresKore != ">=0.1.20 <0.3.0" {
		t.Fatalf("requires_kore = %q", info.RequiresKore)
	}
	if info.Lifecycle != "lazy" {
		t.Fatalf("lifecycle = %q，ADR-0081 §4.1.3 采纳 lazy", info.Lifecycle)
	}
	if info.IdleTimeoutS != 300 {
		t.Fatalf("idle_timeout_s = %d，ADR-0081 §4.1.1 定为 300", info.IdleTimeoutS)
	}
	if info.Entry != "bin/panel-desktop" {
		t.Fatalf("entry = %q，必须是 bin/<id>", info.Entry)
	}
	if !slices.Equal(info.Capabilities, []string{"panel-desktop:ui"}) {
		t.Fatalf("capabilities = %v，ADR-0081 §4.1.1 只允许自有能力 panel-desktop:ui", info.Capabilities)
	}
	if info.Resources.MemoryMB < 4 || info.Resources.MemoryMB > 12 {
		t.Fatalf("resources.memory_mb = %d，协议区间 4–12", info.Resources.MemoryMB)
	}
	if info.Resources.CPUQuota != "10%" {
		t.Fatalf("resources.cpu_quota = %q", info.Resources.CPUQuota)
	}
	if info.Resources.PidsMax < 16 || info.Resources.PidsMax > 512 {
		t.Fatalf("resources.pids_max = %d，协议区间 16–512", info.Resources.PidsMax)
	}
	if info.DepthLevel != "production" && info.DepthLevel != "basic" {
		t.Fatalf("depth_level = %q", info.DepthLevel)
	}
	if info.RequiresRoot {
		t.Fatal("ADR-0081 Q5：面板插件不得持有 root 能力")
	}
	if info.StoreVisibility != "public" {
		t.Fatalf("store_visibility = %q", info.StoreVisibility)
	}
	if info.Web != nil {
		t.Fatalf("web = %+v，桌面 GUI 不走 web 段（ADR-0081 §4.1.1）", info.Web)
	}
	if info.DependsOn == nil || info.Conflicts == nil || info.ScenarioTags == nil {
		t.Fatal("depends_on / conflicts / scenario_tags 必须是数组（G-17）")
	}
	if len(info.DependsOn) != 0 || len(info.Conflicts) != 0 {
		t.Fatalf("depends_on / conflicts 必须为空: %v / %v", info.DependsOn, info.Conflicts)
	}
	if len(info.ScenarioTags) == 0 {
		t.Fatal("scenario_tags 不能为空")
	}
	if info.SizeBytes < 0 {
		t.Fatalf("size_bytes = %d", info.SizeBytes)
	}
	// 桌面插件的 7 个方法必须全部出现在 triggers（含 client.info）。
	for _, action := range []string{"manifest", "tokens", "messages", "config.get", "config.set", "health", "client.info"} {
		if !slices.Contains(info.Triggers, "invoke:"+action) {
			t.Fatalf("triggers 缺 invoke:%s：%v", action, info.Triggers)
		}
	}
}

// TestManifestVersionSync 校验 info.json / manifest.json / 内嵌清单三者版本与身份一致。
func TestManifestVersionSync(t *testing.T) {
	info := readInfo(t)
	data, err := os.ReadFile("manifest.json")
	if err != nil {
		t.Fatalf("读取 manifest.json: %v", err)
	}
	var fileManifest manifest
	if err := json.Unmarshal(data, &fileManifest); err != nil {
		t.Fatalf("解析 manifest.json: %v", err)
	}
	var embedded manifest
	if err := json.Unmarshal(embeddedInfo, &embedded); err != nil {
		t.Fatalf("解析内嵌 manifest: %v", err)
	}
	if info.Version != fileManifest.Version || info.Version != embedded.Version {
		t.Fatalf("版本不一致：info=%s manifest=%s embedded=%s", info.Version, fileManifest.Version, embedded.Version)
	}
	if info.ID != fileManifest.ID || info.ID != embedded.ID {
		t.Fatalf("id 不一致：info=%s manifest=%s embedded=%s", info.ID, fileManifest.ID, embedded.ID)
	}
	if info.Protocol != fileManifest.Protocol || info.Protocol != embedded.Protocol {
		t.Fatalf("protocol 不一致：info=%s manifest=%s embedded=%s", info.Protocol, fileManifest.Protocol, embedded.Protocol)
	}
	if info.RequiresKore != embedded.RequiresKore {
		t.Fatalf("requires_kore 不一致：info=%s embedded=%s", info.RequiresKore, embedded.RequiresKore)
	}
	if !slices.Equal(info.Capabilities, embedded.Capabilities) {
		t.Fatalf("capabilities 不一致：info=%v embedded=%v", info.Capabilities, embedded.Capabilities)
	}
}

// TestNoCrossRepoReplace 校验 go.mod 没有跨仓或绝对路径 replace（G-17）：联调只放 go.work。
func TestNoCrossRepoReplace(t *testing.T) {
	data, err := os.ReadFile("go.mod")
	if err != nil {
		t.Fatalf("读取 go.mod: %v", err)
	}
	for _, line := range strings.Split(string(data), "\n") {
		trimmed := strings.TrimSpace(line)
		if !strings.HasPrefix(trimmed, "replace ") {
			continue
		}
		if strings.Contains(trimmed, "=> ../") || strings.Contains(trimmed, "=> /") {
			t.Fatalf("go.mod 含跨仓 / 绝对路径 replace：%s", trimmed)
		}
	}
}
