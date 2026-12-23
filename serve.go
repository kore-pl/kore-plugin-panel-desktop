package main

import (
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"

	"github.com/pengtang1024/kore/pkg/pluginapi"
)

// serve 执行会话循环：读帧 → 分发 → 写 response；收到 kore.shutdown 后返回 nil。
// 传输层 ping 只回 pong，不进入业务方法表（PLUGIN-SDK §1 step 6）。
func serve(conn net.Conn, cfg config, logger *slog.Logger) error {
	plugin, err := newPanelPlugin(cfg)
	if err != nil {
		return err
	}
	for {
		payload, err := pluginapi.ReadFrame(conn, pluginapi.MaxFrameSize)
		if err != nil {
			if errors.Is(err, io.EOF) {
				return nil // 帧边界上的干净关闭
			}
			return fmt.Errorf("读帧失败: %w", err)
		}
		env, err := pluginapi.DecodeFrame(payload)
		if err != nil {
			return fmt.Errorf("解码帧失败: %w", err)
		}
		switch frame := env.(type) {
		case *pluginapi.Ping:
			if err := pluginapi.WriteJSON(conn, &pluginapi.Pong{Type: pluginapi.TypePong, TS: frame.TS}); err != nil {
				return fmt.Errorf("写 pong 失败: %w", err)
			}
		case *pluginapi.Request:
			// 方法级 panic 不得带走进程：隔离为 E_INTERNAL 响应，会话循环继续服务。
			response, shutdown := dispatchSafely(plugin, frame, logger)
			if err := pluginapi.WriteJSON(conn, response); err != nil {
				if shutdown {
					return nil // 内核已关闭连接，退出码仍按优雅退出
				}
				return fmt.Errorf("写响应失败: %w", err)
			}
			if shutdown {
				return nil
			}
		default:
			logger.Debug("忽略非 request/ping 帧", "type", fmt.Sprintf("%T", env))
		}
	}
}

// panicValue 把 recover 值安全转成字符串，避免任意值实现 Stringer 时二次 panic。
type panicValue struct{ value any }

// String 返回 panic 值的可读文本。
func (p panicValue) String() string { return fmt.Sprint(p.value) }

// dispatchSafely 把方法级 panic 转成 E_INTERNAL 响应帧，保住进程与会话循环。
// 日志只记方法与请求 id，不写 token（凭据不得进日志）。
func dispatchSafely(plugin *panelPlugin, request *pluginapi.Request, logger *slog.Logger) (response *pluginapi.Response, shutdown bool) {
	defer func() {
		if recovered := recover(); recovered != nil {
			logger.Error("方法 panic 已隔离", "method", request.Method, "id", request.ID, "panic", panicValue{value: recovered})
			response = &pluginapi.Response{
				Type:  pluginapi.TypeResponse,
				ID:    request.ID,
				ReqID: request.ReqID,
				Error: &pluginapi.Error{Code: pluginapi.E_INTERNAL, Message: "方法执行异常，已隔离"},
			}
			shutdown = false
		}
	}()
	return plugin.dispatch(request)
}
