package main

import (
	"bytes"
	"encoding/json"
	"io"
	"runtime"
	"time"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// pluginID 是方法域与 info.json.id 的唯一来源；方法名一律 <id>.<action>。
const pluginID = "panel-desktop"

// methodSpec 声明一个对外方法：名字即方法表条目，handler 是该方法的唯一实现。
type methodSpec struct {
	name    string
	handler func(*panelPlugin, json.RawMessage) (any, *pluginapi.Error)
}

// methodTable 是本插件方法面的唯一清单：dispatch、README 与 info.json.triggers
// 必须与它一致（panel_test 交叉断言，防三处漂移）。
var methodTable = []methodSpec{
	{name: pluginID + ".manifest", handler: (*panelPlugin).manifest},
	{name: pluginID + ".tokens", handler: (*panelPlugin).tokens},
	{name: pluginID + ".messages", handler: (*panelPlugin).messages},
	{name: pluginID + ".config.get", handler: (*panelPlugin).configGet},
	{name: pluginID + ".config.set", handler: (*panelPlugin).configSet},
	{name: pluginID + ".health", handler: (*panelPlugin).health},
	{name: pluginID + ".client.info", handler: (*panelPlugin).clientInfo},
}

// lookupMethod 按完整方法名查方法表；未命中返回 nil。
func lookupMethod(name string) *methodSpec {
	for index := range methodTable {
		if methodTable[index].name == name {
			return &methodTable[index]
		}
	}
	return nil
}

// panelPlugin 是一个插件进程实例：运行期配置 + 内嵌契约。
type panelPlugin struct {
	cfg      config
	contract contractData
}

// newPanelPlugin 解析内嵌契约并构造插件；契约损坏时返回错误（拒绝启动）。
func newPanelPlugin(cfg config) (*panelPlugin, error) {
	contract, err := loadContract()
	if err != nil {
		return nil, err
	}
	return &panelPlugin{cfg: cfg, contract: contract}, nil
}

// pingResult 是 kore.ping 的结果（PLUGIN-PROTOCOL §7.1）：不含任何路径或密钥。
type pingResult struct {
	Status     string `json:"status"`
	UptimeS    int64  `json:"uptime_s"`
	Goroutines int    `json:"goroutines"`
}

// dispatch 把请求分发为响应帧；第二个返回值表示收到 kore.shutdown。
func (p *panelPlugin) dispatch(request *pluginapi.Request) (*pluginapi.Response, bool) {
	response := &pluginapi.Response{Type: pluginapi.TypeResponse, ID: request.ID, ReqID: request.ReqID}
	switch request.Method {
	case "kore.shutdown":
		response.Result = json.RawMessage(`{"ok":true}`)
		return response, true
	case "kore.ping":
		response.Result = encodeResult(pingResult{
			Status:     "ready",
			UptimeS:    int64(time.Since(p.cfg.startedAt).Seconds()),
			Goroutines: runtime.NumGoroutine(),
		})
		return response, false
	case "kore.reload":
		response.Result = json.RawMessage(`{"ok":true,"config_digest":""}`)
		return response, false
	}
	spec := lookupMethod(request.Method)
	if spec == nil {
		response.Error = notFound(request.Method)
		return response, false
	}
	result, failure := spec.handler(p, request.Params)
	if failure != nil {
		response.Error = failure
		return response, false
	}
	payload, err := json.Marshal(result)
	if err != nil {
		// 结果类型都由本包定义，序列化失败即编程错误；不回显内部错误细节。
		response.Error = &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "结果序列化失败"}
		return response, false
	}
	response.Result = payload
	return response, false
}

// encodeResult 序列化已知可编码的结果；失败时退回最小合法载荷。
func encodeResult(value any) json.RawMessage {
	payload, err := json.Marshal(value)
	if err != nil {
		return json.RawMessage(`{"status":"ready"}`)
	}
	return payload
}

// notFound 构造 E_NOTFOUND 错误体（§9）。
func notFound(method string) *pluginapi.Error {
	return &pluginapi.Error{Code: pluginapi.E_NOTFOUND, Message: "未知方法：" + method}
}

// invalid 构造 E_INVALID 错误体；message 必须是人话且不含用户原始输入。
func invalid(message string) *pluginapi.Error {
	return &pluginapi.Error{Code: pluginapi.E_INVALID, Message: message}
}

// decodeParams 把 params 解码到显式结构体，并拒绝未知字段：config.set 的
// 白名单字段是安全边界（不得借未知字段写入口令 / 会话 token 等敏感数据）。
func decodeParams(raw json.RawMessage, target any) *pluginapi.Error {
	if len(raw) == 0 || string(raw) == "null" {
		return nil
	}
	decoder := json.NewDecoder(bytes.NewReader(raw))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(target); err != nil {
		return invalid("参数格式不正确：桌面偏好只接受 theme / density / default_page / servers，请勿提交口令或会话 token")
	}
	var trailing json.RawMessage
	if err := decoder.Decode(&trailing); err != io.EOF {
		return invalid("参数格式不正确：一次只能提交一个 JSON 对象，请合并后用一次调用提交")
	}
	return nil
}
