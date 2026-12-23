# 既有路徑變更範圍

Worker 網址為空時保留原本分支。新增傳輸與訊號邏輯集中在 `src/cf_backend.rs`、`src/cf_transport.rs`；原本畫面、輸入、檔案與音訊協定未改寫。

| 既有檔案／路徑 | 必要變更與影響 |
|---|---|
| `src/client.rs` | 在 legacy 連線前選 Worker；驗證原有安全握手；Worker 錯誤直接顯示；線上狀態改問 Worker；CF 音訊診斷節流紀錄；加入 opt-in 實機測試模組 |
| `src/rendezvous_mediator.rs` | Worker 註冊替代 hbbs；停用 legacy direct listener；保留設定重啟通知；啟動時不啟動舊 NAT／HTTP 同步 |
| `src/hbbs_http/sync.rs` | 執行中改用 Worker 時，停止舊 hbbs 背景 HTTP 同步 |
| `src/common.rs` | Worker 模式不做舊 NAT／rendezvous 探測，也不把新連線稽核送往殘留的舊 API 伺服器；本機日誌保留 |
| `src/ipc.rs` | 網址或 token 改變時重啟註冊流程；清空網址時恢復 NAT 探測 |
| `src/ui_interface.rs` | Worker 模式的變更 ID 在 Worker 驗證與註冊，不呼叫 hbbs |
| `src/ui_session_interface.rs` | Worker 錯誤不進 legacy 自動重試 |
| `src/client/io_loop.rs`、`src/server/connection.rs` | Worker 包裝串流沿用 WebRTC 的結束等待，讓關閉訊息有時間送出 |
| `libs/base/src/config/keys.rs` | 新增網址與 token 選項名稱 |
| common `src/config.rs` | token 使用既有本機加密儲存；提供 Worker 線上狀態更新 |
| common `src/lib.rs` | 重用已存在的 WebSocket crate，增加 re-export；將 TURN 套件逐封包 debug 日誌預設降至 warn，避免實際串流時快速寫滿日誌輪替空間（仍可用 RUST_LOG 覆寫） |
| common `src/webrtc.rs` | 每個會話接受獨立 ICE 憑證、保留 TURN URL transport query；只在新增入口套用建立期限；原有建構入口保留 |
| `flutter/lib/desktop/pages/desktop_setting_page.dart` | 新增 Worker 設定，不增加 FFI 介面 |
| `flutter/lib/models/model.dart` | 只在 Worker 模式延後到第一個畫格後啟動，避免立即錯誤被 Connecting 畫面覆蓋；原有多視窗分支保留 |
| `flutter/pubspec.lock` | 四個 git ref 的字串引號正規化，供 Windows Dart 3.5 的 enforce-lockfile 使用；未變更依賴版本 |
| `src/lib.rs` | 宣告兩個新模組 |

common 已直接收錄並包含修改。沒有執行 bridge codegen，沒有修改畫面編碼、輸入注入、音訊編碼或原有密碼驗證演算法。

已做逐檔 diff 與 whitespace 檢查。實機測試的範圍與限制見 [README](README.md#limitations)；保留原版分支不等於重新跑過所有上游平台測試。
