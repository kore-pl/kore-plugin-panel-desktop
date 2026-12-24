package boundary

import (
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// 异常输入（判据① 第 1 类）：写方法 config.set 的零参数与非法 shape 边界。
//
// 零参数（"" / null / {}）不是非法输入：按 G-33 A1 与 panel.go 语义走默认值 /
// 保持当前值，严禁返回 E_INVALID；畸形 shape（非对象、错误字段类型、取值越出闭集、
// 非法 JSON）必须回 E_INVALID 且带可读中文提示，不得 panic、不得写半个偏好文件。
func TestBoundaryConfigSetZeroParams(t *testing.T) {
	t.Parallel()
	dataDir := healthyDataDir(t)
	p := startPlugin(t, plainBin, dataDir, nil)
	p.handshake(t)

	for _, params := range []string{"", "null", "{}"} {
		response := p.call(t, "panel-desktop.config.set", params, "r-zero")
		if response.Error != nil {
			t.Fatalf("config.set 零参数 %q 不得报错（尤其不能 E_INVALID）: %s %s",
				params, response.Error.Code, response.Error.Message)
		}
		var cfg struct {
			Theme       string `json:"theme"`
			Density     string `json:"density"`
			DefaultPage string `json:"default_page"`
			Servers     []struct {
				ID      string `json:"id"`
				Label   string `json:"label"`
				BaseURL string `json:"base_url"`
			} `json:"servers"`
		}
		decodeResult(t, response.Result, &cfg)
		if cfg.Theme != "dark" || cfg.Density != "comfortable" || cfg.DefaultPage != "dashboard" || cfg.Servers == nil || len(cfg.Servers) != 0 {
			t.Fatalf("config.set 零参数 %q 结果不是默认偏好: %+v", params, cfg)
		}
	}
	updated := p.call(t, "panel-desktop.config.set",
		`{"theme":"light","density":"compact","default_page":"plugins"}`, "r-set")
	if updated.Error != nil {
		t.Fatalf("设置非默认偏好失败: %s %s", updated.Error.Code, updated.Error.Message)
	}
	noop := p.call(t, "panel-desktop.config.set", `{}`, "r-noop")
	if noop.Error != nil {
		t.Fatalf("空对象不得报错: %s %s", noop.Error.Code, noop.Error.Message)
	}
	if string(noop.Result) != string(updated.Result) {
		t.Fatalf("零参数覆盖了已有偏好: before=%s after=%s", updated.Result, noop.Result)
	}

	// 未知方法返回 E_NOTFOUND，不是 panic 或空响应。
	unknown := p.call(t, "panel-desktop.noSuchVerb", `{}`, "r-unknown")
	if unknown.Error == nil || unknown.Error.Code != pluginapi.E_NOTFOUND {
		t.Fatalf("未知方法期望 %s，实际 %+v", pluginapi.E_NOTFOUND, unknown.Error)
	}
	p.shutdown(t)
	p.assertNoDataRace(t, "config-set-zero-params")
}

// TestBoundaryConfigSetInvalidShape 断言非法参数形状与非法取值被显式拒绝。
func TestBoundaryConfigSetInvalidShape(t *testing.T) {
	t.Parallel()
	dataDir := healthyDataDir(t)
	p := startPlugin(t, plainBin, dataDir, nil)
	p.handshake(t)

	cases := []struct {
		name    string
		params  string
		wantMsg string
	}{
		{name: "JSON 数组", params: `[]`, wantMsg: "参数格式不正确"},
		{name: "裸字符串", params: `"light"`, wantMsg: "参数格式不正确"},
		{name: "theme 非字符串", params: `{"theme":123}`, wantMsg: "参数格式不正确"},
		{name: "未知 theme", params: `{"theme":"neon"}`, wantMsg: "dark / light"},
		{name: "未知 density", params: `{"density":"huge"}`, wantMsg: "comfortable / compact"},
		{name: "未知默认页", params: `{"default_page":"nope"}`, wantMsg: "桌面支持的页面 id"},
		{name: "不支持页作默认页", params: `{"default_page":"sites"}`, wantMsg: "桌面支持的页面 id"},
		{name: "登录活动作默认页", params: `{"default_page":"login"}`, wantMsg: "登录页除外"},
		{name: "未知字段 password", params: `{"password":"secret"}`, wantMsg: "请勿提交口令"},
		{name: "未知字段 token", params: `{"token":"secret"}`, wantMsg: "请勿提交口令"},
		{name: "servers 带口令", params: `{"servers":[{"id":"s1","label":"主站","base_url":"http://u:p@h"}]}`, wantMsg: "不得包含用户名或口令"},
		{name: "servers 非 http", params: `{"servers":[{"id":"s1","label":"主站","base_url":"ftp://h"}]}`, wantMsg: "http(s) 绝对地址"},
		{name: "servers 重复 id", params: `{"servers":[{"id":"s1","label":"A","base_url":"http://h"},{"id":"s1","label":"B","base_url":"http://h"}]}`, wantMsg: "id 不能重复"},
	}
	for _, tc := range cases {
		tc := tc
		t.Run(tc.name, func(t *testing.T) {
			response := p.call(t, "panel-desktop.config.set", tc.params, "r-invalid-"+tc.name)
			if response.Error == nil {
				t.Fatalf("%s: 期望明确错误码，实际成功: %s", tc.name, response.Result)
			}
			if response.Error.Code != pluginapi.E_INVALID {
				t.Fatalf("%s: 错误码=%q 期望 %q（msg=%s）",
					tc.name, response.Error.Code, pluginapi.E_INVALID, response.Error.Message)
			}
			if !strings.Contains(response.Error.Message, tc.wantMsg) {
				t.Fatalf("%s: 文案 %q 缺少 %q", tc.name, response.Error.Message, tc.wantMsg)
			}
			if len(response.Result) != 0 && string(response.Result) != "null" {
				t.Fatalf("%s: 错误响应不应携带结果载荷: %s", tc.name, response.Result)
			}
		})
	}

	// 所有非法输入均不得污染偏好文件：config.get 仍是默认偏好。
	get := p.call(t, "panel-desktop.config.get", "", "r-get")
	if get.Error != nil {
		t.Fatalf("非法输入后 config.get 失败: %s %s", get.Error.Code, get.Error.Message)
	}
	var cfg struct {
		Theme       string            `json:"theme"`
		Density     string            `json:"density"`
		DefaultPage string            `json:"default_page"`
		Servers     []json.RawMessage `json:"servers"`
	}
	decodeResult(t, get.Result, &cfg)
	if cfg.Theme != "dark" || cfg.Density != "comfortable" || cfg.DefaultPage != "dashboard" || cfg.Servers == nil || len(cfg.Servers) != 0 {
		t.Fatalf("非法输入污染了偏好: %+v", cfg)
	}
	entries, err := os.ReadDir(dataDir)
	if err != nil {
		t.Fatalf("读取数据目录失败: %v", err)
	}
	for _, entry := range entries {
		if strings.HasSuffix(entry.Name(), ".tmp") {
			t.Fatalf("非法输入遗留临时文件: %s", entry.Name())
		}
	}
	// 确认响应载荷不含哨兵令牌（结果不变量的一部分）。
	assertNoSecretLeak(t, "config-set-invalid", []json.RawMessage{get.Result}, p)
	p.shutdown(t)
	p.assertNoDataRace(t, "config-set-invalid-shape")
}
