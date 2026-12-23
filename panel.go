package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// manifestResult 是 panel-desktop.manifest 的对外结果：契约版本、桌面页子集、
// 不支持页声明与资产哈希。桌面 GUI 启动时先调它做兼容检查（ADR-0081 §3.1）。
type manifestResult struct {
	UIContract       string            `json:"ui_contract"`
	APIContract      string            `json:"api_contract"`
	MinClientVersion string            `json:"min_client_version"`
	Pages            []pageInfo        `json:"pages"`
	Unsupported      []unsupportedPage `json:"unsupported"`
	TokensHash       string            `json:"tokens_hash"`
	MessagesHash     string            `json:"messages_hash"`
}

// healthResult 是 panel-desktop.health 的对外结果：版本、契约、资产哈希与就绪状态。
// 边界：只报告状态，不返回 token、路径或任何密钥。
type healthResult struct {
	Status          string `json:"status"`
	PluginID        string `json:"plugin_id"`
	Version         string `json:"version"`
	Protocol        string `json:"protocol"`
	UIContract      string `json:"ui_contract"`
	APIContract     string `json:"api_contract"`
	SubsetVersion   string `json:"subset_version"`
	TokensHash      string `json:"tokens_hash"`
	MessagesHash    string `json:"messages_hash"`
	IAHash          string `json:"ia_hash"`
	UnsupportedHash string `json:"unsupported_hash"`
	Pages           int    `json:"pages"`
	Unsupported     int    `json:"unsupported"`
	ClientArtifacts int    `json:"client_artifacts"`
	UptimeS         int64  `json:"uptime_s"`
	DataDirReady    bool   `json:"data_dir_ready"`
}

// clientArtifact 是一个平台上的桌面 GUI 产物元数据；只给元数据，不下载。
type clientArtifact struct {
	Platform    string `json:"platform"`
	DownloadURL string `json:"download_url"`
	SHA256      string `json:"sha256"`
	SizeBytes   int64  `json:"size_bytes"`
}

// clientInfoResult 是 panel-desktop.client.info 的对外结果。
type clientInfoResult struct {
	PluginID         string           `json:"plugin_id"`
	LatestVersion    string           `json:"latest_version"`
	Channel          string           `json:"channel"`
	RequiresKore     string           `json:"requires_kore"`
	MinPluginVersion string           `json:"min_plugin_version"`
	Artifacts        []clientArtifact `json:"artifacts"`
	Note             string           `json:"note"`
}

const (
	// desktopClientVersion 是桌面 GUI 的最新版本；与插件同一版本线（ADR-0081 Q2.4）。
	desktopClientVersion = "0.1.0"
	// desktopClientChannel 是发布通道；v1 只有 stable。
	desktopClientChannel = "stable"
	// minDesktopPluginVersion 是 GUI 要求的最低插件版本，与 minClientVersion 对称。
	minDesktopPluginVersion = "0.1.0"
)

// desktopClientArtifacts 是各平台 GUI 产物的静态表（仓库内唯一真源）。
// v1 为空：Slint GUI 是下一张卡，尚未构建发布；空数组是明确声明，不是错误。
// 发布后逐条登记 {platform, download_url, sha256, size_bytes}，并同步
// kore-plugins/index/panel-clients.json（OQ-8）。
var desktopClientArtifacts = []clientArtifact{}

// clientInfoNote 解释空产物表；不承诺未发布的产物。
const clientInfoNote = "v1 尚未发布桌面 GUI 产物（Slint GUI 在后续切片交付）：artifacts 为空数组是明确的“暂无产物”，不是错误。发布后在此登记各平台 {platform,download_url,sha256,size_bytes}。"

// manifest 返回 UI 契约版本、桌面页子集、不支持页与令牌 / 文案哈希（ADR-0081 §4.1.2）。
func (p *panelPlugin) manifest(_ json.RawMessage) (any, *pluginapi.Error) {
	return manifestResult{
		UIContract:       uiContract,
		APIContract:      apiContract,
		MinClientVersion: minClientVersion,
		Pages:            p.contract.pages,
		Unsupported:      p.contract.unsupported,
		TokensHash:       p.contract.tokensHash,
		MessagesHash:     p.contract.messagesHash,
	}, nil
}

// tokens 返回 tokens.json 的设计令牌（显式模型，键名保留 CSS 变量原名）。
// 令牌是全局设计常量，没有页面级作用域，因此桌面子集等于全集。
func (p *panelPlugin) tokens(_ json.RawMessage) (any, *pluginapi.Error) {
	return p.contract.tokens, nil
}

// messages 返回中文主表的桌面页子集条目（按 key 排序，客户端可稳定比对）。
func (p *panelPlugin) messages(_ json.RawMessage) (any, *pluginapi.Error) {
	return p.contract.messages, nil
}

// clientInfo 返回桌面 GUI 最新版本与各平台产物元数据；只给元数据，不下载。
func (p *panelPlugin) clientInfo(_ json.RawMessage) (any, *pluginapi.Error) {
	return clientInfoResult{
		PluginID:         pluginID,
		LatestVersion:    desktopClientVersion,
		Channel:          desktopClientChannel,
		RequiresKore:     p.cfg.requiresKore,
		MinPluginVersion: minDesktopPluginVersion,
		Artifacts:        desktopClientArtifacts,
		Note:             clientInfoNote,
	}, nil
}

// health 返回版本、契约版本、资产哈希与就绪状态；不返回密钥。
func (p *panelPlugin) health(_ json.RawMessage) (any, *pluginapi.Error) {
	return healthResult{
		Status:          "ready",
		PluginID:        p.cfg.id,
		Version:         p.cfg.version,
		Protocol:        pluginapi.Protocol,
		UIContract:      uiContract,
		APIContract:     apiContract,
		SubsetVersion:   p.contract.subsetVersion,
		TokensHash:      p.contract.tokensHash,
		MessagesHash:    p.contract.messagesHash,
		IAHash:          p.contract.iaHash,
		UnsupportedHash: p.contract.unsupportedHash,
		Pages:           len(p.contract.pages),
		Unsupported:     len(p.contract.unsupported),
		ClientArtifacts: len(desktopClientArtifacts),
		UptimeS:         int64(time.Since(p.cfg.startedAt).Seconds()),
		DataDirReady:    p.dataDirReady(),
	}, nil
}

// dataDirReady 只读判定数据目录是否可用：已配置且是目录。
func (p *panelPlugin) dataDirReady() bool {
	if p.cfg.dataDir == "" {
		return false
	}
	info, err := os.Stat(p.cfg.dataDir)
	return err == nil && info.IsDir()
}

// 面板偏好：主题、密度、默认页、服务器显示偏好。只落在 KORE_PLUGIN_DATA 下，
// 绝不读写宿主文件；口令 / 会话 token / 客户端证书属于 GUI 的 OS 钥匙串
// （ADR-0081 Q4），本插件不接收、不存储。
const (
	configFileName = "config.json"

	themeDark  = "dark"
	themeLight = "light"

	densityComfortable = "comfortable"
	densityCompact     = "compact"

	defaultPageID = "dashboard"

	// maxServers 是服务器显示偏好条目上限；只是列表偏好，不是连接凭据。
	maxServers = 20
)

// serverPreference 是一个服务器的**非敏感**显示偏好：稳定 id、显示名与基地址。
// 明确没有口令 / token / 私钥字段；base_url 不得含 userinfo。
type serverPreference struct {
	ID      string `json:"id"`
	Label   string `json:"label"`
	BaseURL string `json:"base_url"`
}

// panelConfig 是 config.get 的结果与 config.set 的参数（字段全显式）。
// set 语义：空串 / 省略 servers = 保持当前值，便于客户端只提交改动项；
// 显式空数组 servers=[] 表示清空列表。
type panelConfig struct {
	Theme       string             `json:"theme"`
	Density     string             `json:"density"`
	DefaultPage string             `json:"default_page"`
	Servers     []serverPreference `json:"servers"`
}

// defaultPanelConfig 返回首次运行时的偏好：与主壳深色基线一致。
func defaultPanelConfig() panelConfig {
	return panelConfig{
		Theme:       themeDark,
		Density:     densityComfortable,
		DefaultPage: defaultPageID,
		Servers:     []serverPreference{},
	}
}

// configGet 读取面板偏好；文件不存在时返回默认值。
func (p *panelPlugin) configGet(_ json.RawMessage) (any, *pluginapi.Error) {
	return p.readPanelConfig()
}

// configSet 合并并写入面板偏好，返回写入后的完整配置。
func (p *panelPlugin) configSet(raw json.RawMessage) (any, *pluginapi.Error) {
	var params panelConfig
	if failure := decodeParams(raw, &params); failure != nil {
		return nil, failure
	}
	next, failure := p.readPanelConfig()
	if failure != nil {
		return nil, failure
	}
	if params.Theme != "" {
		next.Theme = params.Theme
	}
	if params.Density != "" {
		next.Density = params.Density
	}
	if params.DefaultPage != "" {
		next.DefaultPage = params.DefaultPage
	}
	if params.Servers != nil {
		next.Servers = params.Servers
	}
	if failure := p.validatePanelConfig(next); failure != nil {
		return nil, failure
	}
	if failure := p.writePanelConfig(next); failure != nil {
		return nil, failure
	}
	return next, nil
}

// configPath 返回偏好文件路径；未配置数据目录时 fail-closed，不落任何宿主路径。
func (p *panelPlugin) configPath() (string, *pluginapi.Error) {
	if p.cfg.dataDir == "" {
		return "", &pluginapi.Error{
			Code:    pluginapi.E_UNSUPPORTED,
			Message: "未配置插件数据目录，面板偏好无法保存；请在 kore 插件环境内运行",
		}
	}
	return filepath.Join(p.cfg.dataDir, configFileName), nil
}

// readPanelConfig 读取偏好文件；不存在返回默认值，损坏则报错而不是静默重置。
func (p *panelPlugin) readPanelConfig() (panelConfig, *pluginapi.Error) {
	path, failure := p.configPath()
	if failure != nil {
		return panelConfig{}, failure
	}
	cfg := defaultPanelConfig()
	data, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return cfg, nil
	}
	if err != nil {
		return panelConfig{}, &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "读取面板偏好失败：请检查插件数据目录权限"}
	}
	if err := json.Unmarshal(data, &cfg); err != nil {
		return panelConfig{}, &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "面板偏好文件已损坏：请删除后重试"}
	}
	if cfg.Servers == nil {
		cfg.Servers = []serverPreference{}
	}
	if failure := p.validatePanelConfig(cfg); failure != nil {
		return panelConfig{}, &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "面板偏好文件含非法值：请删除后重试"}
	}
	return cfg, nil
}

// validatePanelConfig 校验取值闭集；default_page 必须是桌面子集里的真实页面。
func (p *panelPlugin) validatePanelConfig(cfg panelConfig) *pluginapi.Error {
	switch cfg.Theme {
	case themeDark, themeLight:
	default:
		return invalid("theme 只支持 dark / light，请改用其中之一")
	}
	switch cfg.Density {
	case densityComfortable, densityCompact:
	default:
		return invalid("density 只支持 comfortable / compact，请改用其中之一")
	}
	knownPage := false
	for _, page := range p.contract.pages {
		// 登录 / 连接是前置活动，不能作为登录后的默认页。
		if page.Kind == pageKindPage && page.ID == cfg.DefaultPage {
			knownPage = true
			break
		}
	}
	if !knownPage {
		return invalid("default_page 必须是桌面支持的页面 id（见 panel-desktop.manifest 的 pages，登录页除外），请从中选择一个")
	}
	if len(cfg.Servers) > maxServers {
		return invalid(fmt.Sprintf("servers 最多 %d 条", maxServers))
	}
	seen := make(map[string]struct{}, len(cfg.Servers))
	for index, server := range cfg.Servers {
		if failure := validateServerPreference(index, server); failure != nil {
			return failure
		}
		if _, duplicated := seen[server.ID]; duplicated {
			return invalid("servers 的 id 不能重复，请为每台服务器换一个不同的 id")
		}
		seen[server.ID] = struct{}{}
	}
	return nil
}

// serverIDPattern 是服务器偏好 id 的语法：小写短横线标识符。
var serverIDPattern = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,31}$`)

// validateServerPreference 校验一条服务器显示偏好：只有 id / label / http(s) 基地址，
// 且地址不得含用户名或口令（凭据只进 OS 钥匙串）。
func validateServerPreference(index int, server serverPreference) *pluginapi.Error {
	if !serverIDPattern.MatchString(server.ID) {
		return invalid(fmt.Sprintf("servers[%d].id 必须是小写字母 / 数字 / 短横线（1–32 字符）", index))
	}
	if strings.TrimSpace(server.Label) == "" || len(server.Label) > 64 {
		return invalid(fmt.Sprintf("servers[%d].label 必填且不超过 64 字符", index))
	}
	parsed, err := url.Parse(server.BaseURL)
	if err != nil || parsed.Host == "" || (parsed.Scheme != "http" && parsed.Scheme != "https") {
		return invalid(fmt.Sprintf("servers[%d].base_url 必须是 http(s) 绝对地址", index))
	}
	if parsed.User != nil {
		return invalid(fmt.Sprintf("servers[%d].base_url 不得包含用户名或口令：凭据请存操作系统钥匙串", index))
	}
	if len(server.BaseURL) > 512 {
		return invalid(fmt.Sprintf("servers[%d].base_url 不超过 512 字符", index))
	}
	return nil
}

// writePanelConfig 原子写入偏好文件：同目录临时文件 → fsync → rename → 目录 fsync。
// 权限固定 0600、目录 0700，只作用于插件自己的数据目录。
func (p *panelPlugin) writePanelConfig(cfg panelConfig) *pluginapi.Error {
	path, failure := p.configPath()
	if failure != nil {
		return failure
	}
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "创建插件数据目录失败"}
	}
	data, err := json.MarshalIndent(cfg, "", "  ")
	if err != nil {
		return &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "序列化面板偏好失败"}
	}
	data = append(data, '\n')
	tmp, err := os.CreateTemp(dir, ".config-*.tmp")
	if err != nil {
		return &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "写入面板偏好失败：无法创建临时文件"}
	}
	tmpName := tmp.Name()
	// 成功路径 rename 后临时文件已不存在；失败路径由 Remove 兜底，不留残片。
	defer func() { _ = os.Remove(tmpName) }()
	if err := tmp.Chmod(0o600); err != nil {
		_ = tmp.Close()
		return &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "写入面板偏好失败：无法设置文件权限"}
	}
	if _, err := tmp.Write(data); err != nil {
		_ = tmp.Close()
		return &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "写入面板偏好失败"}
	}
	if err := tmp.Sync(); err != nil {
		_ = tmp.Close()
		return &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "写入面板偏好失败：落盘未确认"}
	}
	if err := tmp.Close(); err != nil {
		return &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "写入面板偏好失败：关闭临时文件失败"}
	}
	if err := os.Rename(tmpName, path); err != nil {
		return &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "写入面板偏好失败：替换目标文件失败"}
	}
	if handle, err := os.Open(dir); err == nil {
		_ = handle.Sync()
		_ = handle.Close()
	}
	return nil
}
