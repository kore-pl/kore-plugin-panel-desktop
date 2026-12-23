package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"sort"

	_ "embed"
)

// 契约文件按版本 vendor 进本仓（ADR-0081 §4 Q3：「插件仓按版本 vendor 本目录，
// 并在 manifest 里返回契约版本与哈希」）。唯一真源是 kore 仓 spec/panel-ui/v1/：
// 本仓副本只读，改契约必须先改 kore 再同步；哈希用于客户端做兼容检查。
//
//go:embed contract/panel-ui/v1/ia.json
var iaJSON []byte

//go:embed contract/panel-ui/v1/unsupported.json
var unsupportedJSON []byte

//go:embed contract/panel-ui/v1/tokens.json
var tokensJSON []byte

//go:embed contract/panel-ui/v1/messages/zh-CN.json
var messagesJSON []byte

const (
	// uiContract 是本插件实现的 UI 契约版本（kore/spec/panel-ui/v1）。
	uiContract = "panel.ui.v1"
	// apiContract 是面板客户端直连的内核 HTTP API 契约版本（ADR-0081 Q3/Q5）。
	apiContract = "kore.http.v1"
	// messagesLocale 是 messages 方法返回的主表语言；中文表必须完整，
	// 英文表缺译时由客户端运行期回退中文（契约 README §3）。
	messagesLocale = "zh-CN"
	// minClientVersion 是 manifest 声明的最低面板客户端版本；客户端低于它必须
	// 拒绝渲染并给出人话提示（契约 README §4）。
	minClientVersion = "0.1.0"
	// pageKindPage 表示 ia.json 的真实页面；pageKindActivity 表示登录 / 连接
	// 这类不属于 45 页 IA 的前置活动（unsupported.json.supportedActivities）。
	pageKindPage     = "page"
	pageKindActivity = "activity"
)

// iaDocument 是 ia.json 中本插件需要的字段（其余字段归契约校验脚本）。
type iaDocument struct {
	Contract string   `json:"contract"`
	Hubs     []iaHub  `json:"hubs"`
	Pages    []iaPage `json:"pages"`
}

// iaHub 是一级导航条目；tabs 用于取桌面页所属 tab 的标题键。
type iaHub struct {
	ID            string  `json:"id"`
	Order         int     `json:"order"`
	TitleKey      string  `json:"titleKey"`
	TitleFallback string  `json:"titleFallback"`
	Tabs          []iaTab `json:"tabs"`
}

// iaTab 是一级导航下的子页签。
type iaTab struct {
	ID            string `json:"id"`
	TitleKey      string `json:"titleKey"`
	TitleFallback string `json:"titleFallback"`
}

// iaPage 是 ia.json 的一个页面条目；只取 manifest 对外暴露的字段。
type iaPage struct {
	ID            string `json:"id"`
	Order         int    `json:"order"`
	Hub           string `json:"hub"`
	Tab           string `json:"tab"`
	TitleKey      string `json:"titleKey"`
	TitleFallback string `json:"titleFallback"`
	MinCapability string `json:"minCapability"`
}

// supportedActivity 是桌面子集里除 45 页之外的前置活动（登录 / 服务器连接）。
type supportedActivity struct {
	ID    string `json:"id"`
	Title string `json:"title"`
	Note  string `json:"note"`
}

// webFallback 是「不支持项在 Web 面板中打开」的规则说明。
type webFallback struct {
	Behavior  string `json:"behavior"`
	PathField string `json:"pathField"`
}

// unsupportedEntry 是一条桌面不支持的页面声明：原因 id + 人话原因 + Web 回退 hash。
type unsupportedEntry struct {
	ID            string   `json:"id"`
	TitleKey      string   `json:"titleKey"`
	TitleFallback string   `json:"titleFallback"`
	Reasons       []string `json:"reasons"`
	ReasonText    []string `json:"reasonText"`
	WebPath       string   `json:"webPath"`
}

// unsupportedDocument 是 unsupported.json 的显式模型。
type unsupportedDocument struct {
	Contract            string              `json:"contract"`
	Kind                string              `json:"kind"`
	Platform            string              `json:"platform"`
	SubsetVersion       string              `json:"subsetVersion"`
	Authority           string              `json:"authority"`
	SupportedPageIDs    []string            `json:"supportedPageIds"`
	SupportedActivities []supportedActivity `json:"supportedActivities"`
	ReasonCatalog       map[string]string   `json:"reasonCatalog"`
	Unsupported         []unsupportedEntry  `json:"unsupported"`
	WebFallback         webFallback         `json:"webFallback"`
}

// pageInfo 是 manifest.pages[] 的对外条目（snake_case 是本插件 schema 的约定）。
// kind=page 的条目来自 ia.json；kind=activity 的条目来自 supportedActivities。
type pageInfo struct {
	ID            string `json:"id"`
	Kind          string `json:"kind"`
	Order         int    `json:"order"`
	Hub           string `json:"hub"`
	Tab           string `json:"tab"`
	TitleKey      string `json:"title_key"`
	TitleFallback string `json:"title_fallback"`
	MinCapability string `json:"min_capability"`
}

// unsupportedPage 是 manifest.unsupported[] 的对外条目；web_path 是 Web 面板的
// hash 路由（如 #/sites/sites?section=sites），GUI 用它提供「在 Web 面板中打开」。
type unsupportedPage struct {
	ID            string   `json:"id"`
	TitleKey      string   `json:"title_key"`
	TitleFallback string   `json:"title_fallback"`
	Reasons       []string `json:"reasons"`
	ReasonText    []string `json:"reason_text"`
	WebPath       string   `json:"web_path"`
}

// tokenSource 是 tokens.json 的抽取来源说明。
type tokenSource struct {
	File string `json:"file"`
	Line int    `json:"line"`
	Note string `json:"note"`
}

// metricEntry 是行高类令牌：value 为实测值，token 为对应的 CSS 自定义属性名（无则为 null）。
type metricEntry struct {
	Value  string  `json:"value"`
	Token  *string `json:"token"`
	Source string  `json:"source"`
}

// motionEntry 是动效令牌：在 metricEntry 基础上多一个缓动函数。
type motionEntry struct {
	Value  string  `json:"value"`
	Easing string  `json:"easing"`
	Token  *string `json:"token"`
	Source string  `json:"source"`
}

// tokensDocument 是 panel.ui.v1 设计令牌文档的显式模型：键名保留 CSS 变量原名，
// 不做语义重命名（契约 README §3）。显式建模的理由：方法结果必须定形（G-24），
// 而 round-trip 测试保证该模型对当前契约无损——新增字段时测试先失败，不静默丢数据。
type tokensDocument struct {
	Contract   string                       `json:"contract"`
	Kind       string                       `json:"kind"`
	Sources    []tokenSource                `json:"sources"`
	Color      map[string]map[string]string `json:"color"`
	Space      map[string]string            `json:"space"`
	FontSize   map[string]string            `json:"fontSize"`
	LineHeight map[string]metricEntry       `json:"lineHeight"`
	Radius     map[string]string            `json:"radius"`
	Shadow     map[string]map[string]string `json:"shadow"`
	Metrics    map[string]string            `json:"metrics"`
	Layer      map[string]int               `json:"layer"`
	Motion     map[string]motionEntry       `json:"motion"`
	Notes      []string                     `json:"notes"`
}

// messagesDocument 是 messages/zh-CN.json 的文件形状：entries 是扁平键值表。
type messagesDocument struct {
	Contract string            `json:"contract"`
	Locale   string            `json:"locale"`
	Entries  map[string]string `json:"entries"`
}

// messageEntry 是 messages 方法返回的一条文案。
type messageEntry struct {
	Key  string `json:"key"`
	Text string `json:"text"`
}

// messagesResult 是 messages 方法的对外结果：locale + 按 key 排序的桌面子集条目。
type messagesResult struct {
	Locale  string         `json:"locale"`
	Entries []messageEntry `json:"entries"`
}

// contractData 是内嵌契约解析后的只读视图。
type contractData struct {
	// pages 是桌面子集：supportedActivities 在前（order 为负），随后是
	// ia.json 中 supportedPageIds 的页面，按 ia order 升序。
	pages []pageInfo
	// unsupported 按 unsupported.json 原顺序，保持契约的稳定输出。
	unsupported []unsupportedPage
	// subsetVersion 是 unsupported.json.subsetVersion（子集扩大时独立升版）。
	subsetVersion string
	// tokens 是 tokens.json 的显式模型（全局令牌，桌面子集等于全集）。
	tokens tokensDocument
	// messages 是中文主表按桌面页过滤后的条目。
	messages messagesResult
	// 哈希都是**契约文件原始字节**的 sha256（hex）：客户端拿它与 kore 契约
	// 文件比对，因此不能对重新序列化后的结构求哈希。
	tokensHash      string
	messagesHash    string
	iaHash          string
	unsupportedHash string
}

// loadContract 解析内嵌契约并校验版本、子集划分与关键字段；契约损坏时插件拒绝启动。
func loadContract() (contractData, error) {
	var ia iaDocument
	if err := json.Unmarshal(iaJSON, &ia); err != nil {
		return contractData{}, fmt.Errorf("解析 ia.json: %w", err)
	}
	if ia.Contract != uiContract {
		return contractData{}, fmt.Errorf("ia.json.contract=%q，期望 %q", ia.Contract, uiContract)
	}
	if len(ia.Pages) == 0 {
		return contractData{}, fmt.Errorf("ia.json.pages 为空：manifest 必须至少声明一个页面")
	}

	var unsupportedDoc unsupportedDocument
	if err := json.Unmarshal(unsupportedJSON, &unsupportedDoc); err != nil {
		return contractData{}, fmt.Errorf("解析 unsupported.json: %w", err)
	}
	if unsupportedDoc.Contract != uiContract {
		return contractData{}, fmt.Errorf("unsupported.json.contract=%q，期望 %q", unsupportedDoc.Contract, uiContract)
	}
	if unsupportedDoc.Platform != "desktop" {
		return contractData{}, fmt.Errorf("unsupported.json.platform=%q，期望 desktop", unsupportedDoc.Platform)
	}
	if unsupportedDoc.SubsetVersion == "" {
		return contractData{}, fmt.Errorf("unsupported.json.subsetVersion 不能为空")
	}
	if len(unsupportedDoc.SupportedPageIDs) == 0 || len(unsupportedDoc.SupportedActivities) == 0 {
		return contractData{}, fmt.Errorf("unsupported.json 必须声明 supportedPageIds 与 supportedActivities")
	}

	pagesByID := make(map[string]iaPage, len(ia.Pages))
	for _, page := range ia.Pages {
		if page.ID == "" {
			return contractData{}, fmt.Errorf("ia.json 存在空页面 id")
		}
		if _, duplicated := pagesByID[page.ID]; duplicated {
			return contractData{}, fmt.Errorf("ia.json 页面 id 重复: %s", page.ID)
		}
		pagesByID[page.ID] = page
	}
	supported := make(map[string]struct{}, len(unsupportedDoc.SupportedPageIDs))
	for _, id := range unsupportedDoc.SupportedPageIDs {
		if _, ok := pagesByID[id]; !ok {
			return contractData{}, fmt.Errorf("unsupported.json.supportedPageIds 含 ia.json 不存在的页面 %q", id)
		}
		if _, duplicated := supported[id]; duplicated {
			return contractData{}, fmt.Errorf("unsupported.json.supportedPageIds 重复: %s", id)
		}
		supported[id] = struct{}{}
	}
	unsupportedIDs := make(map[string]struct{}, len(unsupportedDoc.Unsupported))
	for _, entry := range unsupportedDoc.Unsupported {
		if _, ok := pagesByID[entry.ID]; !ok {
			return contractData{}, fmt.Errorf("unsupported.json.unsupported 含 ia.json 不存在的页面 %q", entry.ID)
		}
		if _, ok := supported[entry.ID]; ok {
			return contractData{}, fmt.Errorf("unsupported.json 同时把 %q 列为支持与不支持", entry.ID)
		}
		if _, duplicated := unsupportedIDs[entry.ID]; duplicated {
			return contractData{}, fmt.Errorf("unsupported.json.unsupported 重复: %s", entry.ID)
		}
		unsupportedIDs[entry.ID] = struct{}{}
		if len(entry.Reasons) == 0 || len(entry.ReasonText) == 0 {
			return contractData{}, fmt.Errorf("unsupported.json %q 缺 reasons/reasonText", entry.ID)
		}
		for _, reason := range entry.Reasons {
			if _, ok := unsupportedDoc.ReasonCatalog[reason]; !ok {
				return contractData{}, fmt.Errorf("unsupported.json %q 的原因 %q 不在 reasonCatalog", entry.ID, reason)
			}
		}
		if entry.WebPath == "" || entry.WebPath[0] != '#' {
			return contractData{}, fmt.Errorf("unsupported.json %q 的 webPath 必须是 #/ 开头的 hash 路由", entry.ID)
		}
	}
	if len(ia.Pages) != len(supported)+len(unsupportedIDs) {
		return contractData{}, fmt.Errorf("unsupported.json 未恰好划分 ia.json 的 %d 个页面（支持 %d / 不支持 %d）",
			len(ia.Pages), len(supported), len(unsupportedIDs))
	}

	pages := make([]pageInfo, 0, len(supported)+len(unsupportedDoc.SupportedActivities))
	for index, activity := range unsupportedDoc.SupportedActivities {
		if activity.ID == "" || activity.Title == "" {
			return contractData{}, fmt.Errorf("unsupported.json.supportedActivities[%d] 缺 id/title", index)
		}
		pages = append(pages, pageInfo{
			ID:   activity.ID,
			Kind: pageKindActivity,
			// 活动排在所有页面之前：页面 order 从 1 开始（ia.json），活动取负值。
			Order:         index - len(unsupportedDoc.SupportedActivities),
			Hub:           "auth",
			Tab:           activity.ID,
			TitleKey:      "",
			TitleFallback: activity.Title,
			MinCapability: "read",
		})
	}
	for _, page := range ia.Pages {
		if _, ok := supported[page.ID]; !ok {
			continue
		}
		if page.Hub == "" || page.TitleKey == "" || page.MinCapability == "" {
			return contractData{}, fmt.Errorf("ia.json 支持页 %q 缺 hub/titleKey/minCapability", page.ID)
		}
		pages = append(pages, pageInfo{
			ID:            page.ID,
			Kind:          pageKindPage,
			Order:         page.Order,
			Hub:           page.Hub,
			Tab:           page.Tab,
			TitleKey:      page.TitleKey,
			TitleFallback: page.TitleFallback,
			MinCapability: page.MinCapability,
		})
	}
	sort.SliceStable(pages, func(left, right int) bool { return pages[left].Order < pages[right].Order })

	unsupported := make([]unsupportedPage, 0, len(unsupportedDoc.Unsupported))
	for _, entry := range unsupportedDoc.Unsupported {
		unsupported = append(unsupported, unsupportedPage{
			ID:            entry.ID,
			TitleKey:      entry.TitleKey,
			TitleFallback: entry.TitleFallback,
			Reasons:       entry.Reasons,
			ReasonText:    entry.ReasonText,
			WebPath:       entry.WebPath,
		})
	}

	var tokens tokensDocument
	if err := json.Unmarshal(tokensJSON, &tokens); err != nil {
		return contractData{}, fmt.Errorf("解析 tokens.json: %w", err)
	}
	if tokens.Contract != uiContract {
		return contractData{}, fmt.Errorf("tokens.json.contract=%q，期望 %q", tokens.Contract, uiContract)
	}

	var messages messagesDocument
	if err := json.Unmarshal(messagesJSON, &messages); err != nil {
		return contractData{}, fmt.Errorf("解析 messages/zh-CN.json: %w", err)
	}
	if messages.Contract != uiContract {
		return contractData{}, fmt.Errorf("messages/zh-CN.json.contract=%q，期望 %q", messages.Contract, uiContract)
	}
	if messages.Locale != messagesLocale {
		return contractData{}, fmt.Errorf("messages/zh-CN.json.locale=%q，期望 %q", messages.Locale, messagesLocale)
	}
	entries := desktopMessages(messages.Entries, pages, ia.Hubs)
	if len(entries) == 0 {
		return contractData{}, fmt.Errorf("messages 桌面子集为空：契约缺少通用文案")
	}

	return contractData{
		pages:           pages,
		unsupported:     unsupported,
		subsetVersion:   unsupportedDoc.SubsetVersion,
		tokens:          tokens,
		messages:        messagesResult{Locale: messagesLocale, Entries: entries},
		tokensHash:      hashHex(tokensJSON),
		messagesHash:    hashHex(messagesJSON),
		iaHash:          hashHex(iaJSON),
		unsupportedHash: hashHex(unsupportedJSON),
	}, nil
}

// pageMessagePrefixes 是页面专属文案前缀：桌面只带支持页面的前缀。
// dashboard / monitor / logs / health 没有专属前缀，只用 common.* 与 nav.*。
var pageMessagePrefixes = map[string][]string{
	"store":    {"store."},
	"plugins":  {"store."},
	"settings": {"settings."},
}

// desktopMessages 过滤出桌面需要的文案：
//   - 全部 common.*（所有页面的加载 / 空 / 错误 / 确认态）；
//   - 支持页及其 hub/tab 的 nav.* 标题键；
//   - 支持页的专属前缀（pageMessagePrefixes）。
//
// 不在契约里的标题键直接跳过（ia.json 同时给了 titleFallback，客户端不会显示裸键）。
func desktopMessages(entries map[string]string, pages []pageInfo, hubs []iaHub) []messageEntry {
	needed := make(map[string]struct{})
	for key := range entries {
		if len(key) >= len("common.") && key[:len("common.")] == "common." {
			needed[key] = struct{}{}
		}
	}
	hubsByID := make(map[string]iaHub, len(hubs))
	for _, hub := range hubs {
		hubsByID[hub.ID] = hub
	}
	for _, page := range pages {
		if page.TitleKey != "" {
			needed[page.TitleKey] = struct{}{}
		}
		if hub, ok := hubsByID[page.Hub]; ok {
			if hub.TitleKey != "" {
				needed[hub.TitleKey] = struct{}{}
			}
			for _, tab := range hub.Tabs {
				if tab.ID == page.Tab && tab.TitleKey != "" {
					needed[tab.TitleKey] = struct{}{}
				}
			}
		}
		for _, prefix := range pageMessagePrefixes[page.ID] {
			for key := range entries {
				if len(key) >= len(prefix) && key[:len(prefix)] == prefix {
					needed[key] = struct{}{}
				}
			}
		}
	}
	result := make([]messageEntry, 0, len(needed))
	for key := range needed {
		text, ok := entries[key]
		if !ok {
			continue
		}
		result = append(result, messageEntry{Key: key, Text: text})
	}
	sort.Slice(result, func(left, right int) bool { return result[left].Key < result[right].Key })
	return result
}

// hashHex 返回字节串 sha256 的小写 hex。
func hashHex(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}
