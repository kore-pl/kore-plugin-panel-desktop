package boundary

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// TestBoundaryResultInvariants 断言 manifest / tokens / messages / health / client.info 的返回不变量：
// 契约版本 panel.ui.v1、资产哈希等于契约文件原始字节 sha256、文案按 key 排序、
// 桌面支持页与不支持页声明一致、client.info 含 requires_kore 与产物表，
// health 如实报告数据目录状态，且任何结果都不返回密钥 / 路径 / 令牌。
func TestBoundaryResultInvariants(t *testing.T) {
	t.Parallel()
	dataDir := healthyDataDir(t)
	p := startPlugin(t, plainBin, dataDir, nil)
	p.handshake(t)

	methods := []string{"manifest", "tokens", "messages", "health", "client.info"}
	responses := make([]json.RawMessage, 0, len(methods))
	raw := map[string]json.RawMessage{}
	for _, action := range methods {
		response := p.call(t, "panel-desktop."+action, "", "r-inv-"+action)
		if response.Error != nil {
			t.Fatalf("panel-desktop.%s 失败: %s %s", action, response.Error.Code, response.Error.Message)
		}
		if strings.Contains(string(response.Result), dataDir) {
			t.Fatalf("panel-desktop.%s 返回了数据目录路径: %s", action, response.Result)
		}
		responses = append(responses, response.Result)
		raw[action] = response.Result
	}
	assertNoSecretLeak(t, "result-invariants", responses, p)

	var manifest struct {
		UIContract       string `json:"ui_contract"`
		APIContract      string `json:"api_contract"`
		MinClientVersion string `json:"min_client_version"`
		Pages            []struct {
			ID            string `json:"id"`
			Kind          string `json:"kind"`
			Order         int    `json:"order"`
			Hub           string `json:"hub"`
			TitleKey      string `json:"title_key"`
			TitleFallback string `json:"title_fallback"`
			MinCapability string `json:"min_capability"`
		} `json:"pages"`
		Unsupported []struct {
			ID         string   `json:"id"`
			TitleKey   string   `json:"title_key"`
			Reasons    []string `json:"reasons"`
			ReasonText []string `json:"reason_text"`
			WebPath    string   `json:"web_path"`
		} `json:"unsupported"`
		TokensHash   string `json:"tokens_hash"`
		MessagesHash string `json:"messages_hash"`
	}
	decodeResult(t, raw["manifest"], &manifest)
	if manifest.UIContract != "panel.ui.v1" || manifest.APIContract != "kore.http.v1" {
		t.Fatalf("manifest 契约版本 = %q / %q", manifest.UIContract, manifest.APIContract)
	}
	if manifest.MinClientVersion != "0.1.0" || len(manifest.Pages) == 0 {
		t.Fatalf("manifest 缺少最低客户端版本或页面表: %+v", manifest)
	}
	if len(manifest.Unsupported) == 0 {
		t.Fatal("桌面子集必须显式声明不支持页及其原因")
	}
	pageIDs := make(map[string]struct{}, len(manifest.Pages))
	prevOrder := -1
	for _, page := range manifest.Pages {
		if page.ID == "" || page.Hub == "" || page.MinCapability == "" ||
			(page.TitleKey == "" && page.TitleFallback == "") ||
			(page.Kind == "page" && page.TitleKey == "") ||
			(page.Kind != "page" && page.Kind != "activity") {
			t.Fatalf("manifest.pages 条目缺字段: %+v", page)
		}
		if page.Order < prevOrder {
			t.Fatalf("manifest.pages 未按 order 升序: %+v", manifest.Pages)
		}
		prevOrder = page.Order
		pageIDs[page.ID] = struct{}{}
	}
	for _, item := range manifest.Unsupported {
		if item.ID == "" || item.TitleKey == "" || len(item.Reasons) == 0 ||
			len(item.ReasonText) != len(item.Reasons) || item.WebPath == "" {
			t.Fatalf("manifest.unsupported 条目不完备: %+v", item)
		}
		if _, supported := pageIDs[item.ID]; supported {
			t.Fatalf("manifest.unsupported 与 pages 冲突: %q 同时声明支持与不支持", item.ID)
		}
	}

	// tokens 与 messages 哈希必须是内嵌契约原始字节的 sha256（客户端据此比对版本）。
	tokensHash := fileSHA256(t, filepath.Join(rootDir, "contract", "panel-ui", "v1", "tokens.json"))
	messagesHash := fileSHA256(t, filepath.Join(rootDir, "contract", "panel-ui", "v1", "messages", "zh-CN.json"))
	iaHash := fileSHA256(t, filepath.Join(rootDir, "contract", "panel-ui", "v1", "ia.json"))
	unsupportedHash := fileSHA256(t, filepath.Join(rootDir, "contract", "panel-ui", "v1", "unsupported.json"))
	if manifest.TokensHash != tokensHash || manifest.MessagesHash != messagesHash {
		t.Fatalf("manifest 资产哈希漂移: tokens=%q/%q messages=%q/%q",
			manifest.TokensHash, tokensHash, manifest.MessagesHash, messagesHash)
	}

	var tokens struct {
		Contract string                       `json:"contract"`
		Color    map[string]map[string]string `json:"color"`
		Space    map[string]string            `json:"space"`
	}
	decodeResult(t, raw["tokens"], &tokens)
	if tokens.Contract != "panel.ui.v1" || len(tokens.Color) == 0 || len(tokens.Space) == 0 {
		t.Fatalf("tokens 契约形状异常: contract=%q color=%d space=%d",
			tokens.Contract, len(tokens.Color), len(tokens.Space))
	}

	var messages struct {
		Locale  string `json:"locale"`
		Entries []struct {
			Key  string `json:"key"`
			Text string `json:"text"`
		} `json:"entries"`
	}
	decodeResult(t, raw["messages"], &messages)
	if messages.Locale != "zh-CN" || len(messages.Entries) == 0 {
		t.Fatalf("messages 契约形状异常: locale=%q entries=%d", messages.Locale, len(messages.Entries))
	}
	for i, entry := range messages.Entries {
		if entry.Key == "" || entry.Text == "" {
			t.Fatalf("messages.entries[%d] 缺 key 或 text: %+v", i, entry)
		}
		if i > 0 && messages.Entries[i-1].Key >= entry.Key {
			t.Fatalf("messages.entries 未按 key 升序: %q >= %q", messages.Entries[i-1].Key, entry.Key)
		}
	}

	var health struct {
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
	decodeResult(t, raw["health"], &health)
	if health.Status != "ready" || health.PluginID != "panel-desktop" || health.Version != "0.1.1" ||
		health.Protocol != "kore.plugin.v1" || health.UIContract != "panel.ui.v1" ||
		health.APIContract != "kore.http.v1" || health.TokensHash != tokensHash ||
		health.MessagesHash != messagesHash || health.Pages != len(manifest.Pages) ||
		health.IAHash != iaHash || health.UnsupportedHash != unsupportedHash ||
		health.SubsetVersion != "v1" || health.Unsupported != len(manifest.Unsupported) ||
		health.ClientArtifacts != 0 || health.UptimeS < 0 || !health.DataDirReady {
		t.Fatalf("health 返回不变量不成立: %+v", health)
	}

	// client.info 是桌面特有方法：只给元数据与产物表，不下载、不泄露凭据。
	var clientInfo struct {
		PluginID         string `json:"plugin_id"`
		LatestVersion    string `json:"latest_version"`
		Channel          string `json:"channel"`
		RequiresKore     string `json:"requires_kore"`
		MinPluginVersion string `json:"min_plugin_version"`
		Artifacts        []struct {
			Platform    string `json:"platform"`
			DownloadURL string `json:"download_url"`
			SHA256      string `json:"sha256"`
			SizeBytes   int64  `json:"size_bytes"`
		} `json:"artifacts"`
		Note string `json:"note"`
	}
	decodeResult(t, raw["client.info"], &clientInfo)
	if clientInfo.PluginID != "panel-desktop" || clientInfo.LatestVersion != "0.1.0" ||
		clientInfo.Channel != "stable" || clientInfo.MinPluginVersion != "0.1.0" ||
		clientInfo.Artifacts == nil || len(clientInfo.Artifacts) != 0 ||
		strings.TrimSpace(clientInfo.Note) == "" {
		t.Fatalf("client.info 返回不变量不成立: %+v", clientInfo)
	}
	if clientInfo.RequiresKore != ">=0.1.20 <0.3.0" {
		t.Fatalf("client.info.requires_kore=%q，期望 >=0.1.20 <0.3.0", clientInfo.RequiresKore)
	}
	p.shutdown(t)
	p.assertNoDataRace(t, "result-invariants")
}

// fileSHA256 返回契约文件原始字节的小写 hex sha256。
func fileSHA256(t *testing.T, path string) string {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("读取契约文件 %s 失败: %v", path, err)
	}
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}
