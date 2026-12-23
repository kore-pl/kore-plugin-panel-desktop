package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"testing"
)

// koreContractDir 返回 kore 仓 spec/panel-ui/v1 的位置：
// KORE_SPEC_DIR 优先，否则按兄弟仓布局 ../kore/spec/panel-ui/v1。
// 本仓独立成仓，因此跨仓一致性用例在 kore 源码不可达时显式 skip，而不是失败。
func koreContractDir(t *testing.T) string {
	t.Helper()
	if dir := os.Getenv("KORE_SPEC_DIR"); dir != "" {
		return dir
	}
	return filepath.Join("..", "kore", "spec", "panel-ui", "v1")
}

// TestContractMatchesKore 校验 vendored 契约与 kore 真源逐字节一致（漂移即失败）。
func TestContractMatchesKore(t *testing.T) {
	dir := koreContractDir(t)
	if info, err := os.Stat(dir); err != nil || !info.IsDir() {
		t.Skipf("kore 契约目录不可达（%s）：本用例只在带 kore 源码的环境运行", dir)
	}
	cases := []struct {
		name     string
		embedded []byte
	}{
		{name: "ia.json", embedded: iaJSON},
		{name: "unsupported.json", embedded: unsupportedJSON},
		{name: "tokens.json", embedded: tokensJSON},
		{name: filepath.Join("messages", "zh-CN.json"), embedded: messagesJSON},
	}
	for _, testCase := range cases {
		t.Run(testCase.name, func(t *testing.T) {
			path := filepath.Join(dir, testCase.name)
			want, err := os.ReadFile(path)
			if errors.Is(err, fs.ErrNotExist) {
				t.Skipf("kore 契约缺 %s：上游尚未交付该文件", path)
			}
			if err != nil {
				t.Fatalf("读取 %s: %v", path, err)
			}
			if !bytes.Equal(want, testCase.embedded) {
				t.Fatalf("契约漂移：%s 与 kore 真源不一致（sha256 %s != %s），请重新 vendor 并同步 CHANGELOG",
					testCase.name, hashHex(testCase.embedded), hashHex(want))
			}
		})
	}
}

// TestContractHashes 锁定当前契约哈希：vendor 更新时此用例失败，强制同步 manifest 的对外口径。
// 哈希是客户端兼容检查的依据，不能随构建环境变化。
func TestContractHashes(t *testing.T) {
	plugin := newTestPlugin(t)
	if got := plugin.contract.tokensHash; got != hashHex(tokensJSON) {
		t.Fatalf("tokensHash = %s，期望契约文件原始字节的 sha256 %s", got, hashHex(tokensJSON))
	}
	if got := plugin.contract.messagesHash; got != hashHex(messagesJSON) {
		t.Fatalf("messagesHash = %s，期望 %s", got, hashHex(messagesJSON))
	}
	if got := plugin.contract.iaHash; got != hashHex(iaJSON) {
		t.Fatalf("iaHash = %s，期望 %s", got, hashHex(iaJSON))
	}
	if got := plugin.contract.unsupportedHash; got != hashHex(unsupportedJSON) {
		t.Fatalf("unsupportedHash = %s，期望 %s", got, hashHex(unsupportedJSON))
	}
}

// TestSubsetPartition 校验 supportedPageIds 与 unsupported 恰好划分 ia.json 的全部页面。
func TestSubsetPartition(t *testing.T) {
	var ia iaDocument
	if err := json.Unmarshal(iaJSON, &ia); err != nil {
		t.Fatalf("解析 ia.json: %v", err)
	}
	var unsupported unsupportedDocument
	if err := json.Unmarshal(unsupportedJSON, &unsupported); err != nil {
		t.Fatalf("解析 unsupported.json: %v", err)
	}
	if unsupported.Contract != uiContract || unsupported.Platform != "desktop" {
		t.Fatalf("unsupported.json 头字段 = %q / %q", unsupported.Contract, unsupported.Platform)
	}
	if unsupported.SubsetVersion != "v1" {
		t.Fatalf("subsetVersion = %q", unsupported.SubsetVersion)
	}
	if len(unsupported.SupportedPageIDs) != 7 || len(unsupported.Unsupported) != 38 {
		t.Fatalf("子集计数 = 支持 %d / 不支持 %d，期望 7 / 38", len(unsupported.SupportedPageIDs), len(unsupported.Unsupported))
	}
	if len(ia.Pages) != 45 {
		t.Fatalf("ia.json 页面数 = %d，期望 45", len(ia.Pages))
	}
	all := make(map[string]struct{}, len(ia.Pages))
	for _, page := range ia.Pages {
		all[page.ID] = struct{}{}
	}
	seen := make(map[string]struct{}, len(ia.Pages))
	for _, id := range unsupported.SupportedPageIDs {
		if _, ok := all[id]; !ok {
			t.Fatalf("supportedPageIds 含不存在的页面 %q", id)
		}
		seen[id] = struct{}{}
	}
	for _, entry := range unsupported.Unsupported {
		if _, ok := all[entry.ID]; !ok {
			t.Fatalf("unsupported 含不存在的页面 %q", entry.ID)
		}
		if _, ok := seen[entry.ID]; ok {
			t.Fatalf("页面 %q 同时被列为支持与不支持", entry.ID)
		}
		seen[entry.ID] = struct{}{}
		if len(entry.Reasons) == 0 || len(entry.ReasonText) == 0 {
			t.Fatalf("%q 缺原因", entry.ID)
		}
		for index, reason := range entry.Reasons {
			if text, ok := unsupported.ReasonCatalog[reason]; !ok || text != entry.ReasonText[index] {
				t.Fatalf("%q 的原因 %q 与 reasonCatalog 不一致", entry.ID, reason)
			}
		}
		if entry.WebPath == "" || entry.WebPath[0] != '#' {
			t.Fatalf("%q 的 webPath 必须是 hash 路由: %q", entry.ID, entry.WebPath)
		}
	}
	if len(seen) != len(all) {
		t.Fatalf("划分不完整：覆盖 %d / %d", len(seen), len(all))
	}
}

// TestManifestPagesMatchIA 校验 manifest.pages 来自 ia.json 的桌面子集，顺序与字段一致。
func TestManifestPagesMatchIA(t *testing.T) {
	plugin := newTestPlugin(t)
	var ia iaDocument
	if err := json.Unmarshal(iaJSON, &ia); err != nil {
		t.Fatalf("解析 ia.json: %v", err)
	}
	var unsupported unsupportedDocument
	if err := json.Unmarshal(unsupportedJSON, &unsupported); err != nil {
		t.Fatalf("解析 unsupported.json: %v", err)
	}
	supported := make(map[string]struct{}, len(unsupported.SupportedPageIDs))
	for _, id := range unsupported.SupportedPageIDs {
		supported[id] = struct{}{}
	}
	want := make([]iaPage, 0, len(supported))
	for _, page := range ia.Pages {
		if _, ok := supported[page.ID]; ok {
			want = append(want, page)
		}
	}
	got := make([]pageInfo, 0, len(want))
	for _, page := range plugin.contract.pages {
		if page.Kind == pageKindPage {
			got = append(got, page)
		}
	}
	if len(got) != len(want) {
		t.Fatalf("manifest 页面数 = %d，ia 支持页 = %d", len(got), len(want))
	}
	for index, page := range want {
		actual := got[index]
		if actual.ID != page.ID || actual.Order != page.Order || actual.Hub != page.Hub || actual.Tab != page.Tab ||
			actual.TitleKey != page.TitleKey || actual.TitleFallback != page.TitleFallback || actual.MinCapability != page.MinCapability {
			t.Fatalf("pages[%d] = %+v，ia.json = %+v", index, actual, page)
		}
	}
	activities := make([]pageInfo, 0, 1)
	for _, page := range plugin.contract.pages {
		if page.Kind == pageKindActivity {
			activities = append(activities, page)
		}
	}
	if len(activities) != len(unsupported.SupportedActivities) {
		t.Fatalf("活动数 = %d，契约 = %d", len(activities), len(unsupported.SupportedActivities))
	}
	if activities[0].TitleFallback != unsupported.SupportedActivities[0].Title {
		t.Fatalf("登录活动标题 = %q，契约 = %q", activities[0].TitleFallback, unsupported.SupportedActivities[0].Title)
	}
}

// TestManifestUnsupportedMatchesContract 校验 manifest.unsupported 与 unsupported.json 逐条一致。
func TestManifestUnsupportedMatchesContract(t *testing.T) {
	plugin := newTestPlugin(t)
	var unsupported unsupportedDocument
	if err := json.Unmarshal(unsupportedJSON, &unsupported); err != nil {
		t.Fatalf("解析 unsupported.json: %v", err)
	}
	if len(plugin.contract.unsupported) != len(unsupported.Unsupported) {
		t.Fatalf("unsupported 数 = %d，契约 = %d", len(plugin.contract.unsupported), len(unsupported.Unsupported))
	}
	for index, want := range unsupported.Unsupported {
		got := plugin.contract.unsupported[index]
		if got.ID != want.ID || got.TitleKey != want.TitleKey || got.TitleFallback != want.TitleFallback || got.WebPath != want.WebPath {
			t.Fatalf("unsupported[%d] = %+v，契约 = %+v", index, got, want)
		}
		if len(got.Reasons) != len(want.Reasons) || len(got.ReasonText) != len(want.ReasonText) {
			t.Fatalf("unsupported[%d] 原因长度不一致", index)
		}
	}
}
