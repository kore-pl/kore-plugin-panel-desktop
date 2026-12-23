package main

import (
	"encoding/json"
	"testing"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// writeMethods 是 A1 判据覆盖的写方法清单：新增写方法时必须在此登记。
// 只列真正写数据的对外方法（config.set 写偏好文件），读方法不在此。
var writeMethods = []string{pluginID + ".config.set"}

// TestWriteMethodsZeroParam 是 G-33 A1 的 in-process 零参数用例：
// 写方法不带任何参数调用时，必须按预设 / 默认值走通或给出可读的环境类错误，
// 不得返回 E_INVALID（参数缺失不是错误），更不得 panic。
func TestWriteMethodsZeroParam(t *testing.T) {
	plugin := newTestPlugin(t)
	for _, method := range writeMethods {
		response := invoke(t, plugin, method, "")
		if response.Error == nil {
			var result panelConfig
			if err := json.Unmarshal(response.Result, &result); err != nil {
				t.Fatalf("%s 零参数成功但结果不可解析: %v（原始 %s）", method, err, response.Result)
			}
			continue
		}
		if response.Error.Code == pluginapi.E_INVALID {
			t.Fatalf("%s 零参数不得返回 E_INVALID（应走默认值）: %s", method, response.Error.Message)
		}
		if response.Error.Message == "" {
			t.Fatalf("%s 零参数错误缺少可读文案（code=%s）", method, response.Error.Code)
		}
	}
}
