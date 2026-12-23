# RustDesk Serverless

[English](README.md) · **繁體中文**

利用 Cloudflare 的免費額度，免費或低成本自架遠端桌面，免維護 VPS。這是獨立開發的 RustDesk 修改版，每位部署者都使用自己的 Cloudflare 帳戶、私人 Worker 與裝置資料。

兩端沿用 RustDesk 原生介面、登入驗證、影像編碼、音訊、鍵鼠與檔案傳輸協定。WebRTC DataChannel 承載工作階段。**桌面資料不經過 Worker 或 Durable Object**，這兩者負責連線協調與用量政策。

## 運作流程

```mermaid
flowchart TD
    H[Windows 被控端] -->|透過 WSS 註冊裝置| W[Worker 與 SQLite Durable Object]
    C[控制端] -->|指定裝置 ID| W
    W --> Q{TURN 還有可用預算嗎？}
    Q -->|有| T[簽發短效 TURN 憑證]
    Q -->|不足或無法查詢| P[提供 STUN 嘗試直連]
    T --> S[經 Worker 交換 SDP 和 ICE 資訊]
    P --> S
    S --> A[確認裝置身分並執行 RustDesk 登入]
    A --> D[使用 WebRTC DataChannel 傳輸]
    D -->|中繼| R[Cloudflare TURN]
    D -->|直連| B[裝置對裝置]
    R -->|續期或切換直連| M[建立替代通道並補送尚未確認的資料]
    M --> D
```

1. 被控端簽署註冊請求。Durable Object 記住裝置公鑰，透過 WebSocket 休眠機制維持訊號連線。
2. 控制端輸入裝置 ID。兩端共用同一部署的存取 token，登入仍需原有 RustDesk 密碼或被控端同意。
3. 預算充足時使用 TURN。預算耗盡或用量查詢失敗時，透過 STUN 嘗試 P2P 直連。能否直連取決於雙方網路。
4. 控制端約每 30 秒查詢一次政策。續期或切換直連時，使用新通道接手原本的工作階段，無須重新登入。交接失敗會顯示錯誤並結束連線。

**填入 Worker 網址後，連線失敗不會回退到公用或私人 RustDesk relay。** 清空網址才會恢復上游的連線方式。

## 免費額度與成本

以下為 2026 年 12 月 23 日查閱的官方資料。額度由帳戶共用，每套部署不會另獲一份。

| 服務 | 免費額度 | 本專案用途與限制 |
| --- | --- | --- |
| [Realtime TURN](https://developers.cloudflare.com/realtime/pricing/) | 每月前 1,000 GB 的 Realtime 對外流量 | 超額每 GB 0.05 美元。其他 Realtime 用量也可能消耗同一份額度。 |
| [Workers Free](https://developers.cloudflare.com/workers/platform/pricing/) | 每天 100,000 次請求，每次 10 毫秒 CPU 時間 | 訊號交換、裝置狀態、政策查詢 |
| [Durable Objects Free](https://developers.cloudflare.com/durable-objects/platform/pricing/) | 每天 100,000 次請求、13,000 GB-s | SQLite 每天可讀 500 萬列、寫 10 萬列，共 5 GB 儲存空間。超額可能造成服務中斷。 |

每天 8 小時、每月 30 天，**平均 TURN 計費流量每 1 Mbps 約等於每月 108 GB**。平均 5 Mbps 約 540 GB。請用 Cloudflare 實際對外流量估算，影片原始碼率無法直接換算成遠端桌面流量。

預設 **950 GB** 是切換門檻，無法保證帳單上限。Worker 約每五分鐘更新帳戶 TURN 用量，並和「本月起始基準加上客戶端回報中繼資料量的三倍」取較高值。保守估算可能提早切換。回報延遲、其他服務流量和帳期差異仍可能造成額外費用。切到直連後，該次工作階段會維持直連。

## 自行部署

1. 在 Cloudflare 啟用 workers.dev 和 Realtime TURN。建立 TURN 金鑰、限目標帳戶使用的 Workers 部署 token，以及獨立的帳戶分析唯讀 token。
2. 使用 Python 3.12 以上版本，在虛擬環境執行 `python3 -m pip install pynacl websockets`。依照[部署文件](DEPLOY.md)建立私有 JSON，預設放在 repo 外的 `~/.config/rustdesk-cf/credentials.json`，也可以用 `RUSTDESK_CF_CREDENTIALS` 指定路徑。
3. 在專案根目錄執行 `python3 scripts/deploy_worker.py`。腳本會設定 Worker、SQLite Durable Objects 和 secrets，並將自動產生的客戶端 token、身分種子及網址寫回私有檔案。請妥善備份，更新時沿用。TURN 憑證預設有效一小時。
4. [編譯兩端修改版](BUILD.md)。在 **設定 → 網路 → Cloudflare Worker** 只填入 `worker_url` 與 `client_token`。請關閉官方自動更新，以免覆蓋修改版。先讓被控端上線，再使用原本的 ID 和登入方式連線。

## 專案目錄

| 路徑 | 用途 |
| --- | --- |
| [rustdesk/](rustdesk/) | 修改版原生 RustDesk 與 Flutter 桌面介面 |
| [cf_backend.rs](rustdesk/src/cf_backend.rs) 和 [cf_transport.rs](rustdesk/src/cf_transport.rs) | 訊號、連線政策、重試與通道交接 |
| [rustdesk/libs/hbb_common/](rustdesk/libs/hbb_common/) | 修改後的共用函式庫，已直接收錄 |
| [cloudflare/worker/](cloudflare/worker/) | Worker、Durable Object、Wrangler 設定和測試 |
| [scripts/](scripts/) | 部署、線上驗證、編譯和測試輔助腳本 |
| [bridges/](bridges/) | 對應本次基線和平台的 Flutter bridge 原始碼 |

## 測試與限制

執行 `npm --prefix cloudflare/worker ci` 和 `npm --prefix cloudflare/worker test` 跑本機測試。部署後用 `python3 scripts/test_worker.py` 驗證訊號。只有執行 common 上游代理測試時，才需要執行 `python3 scripts/fetch_test_fixtures.py` 下載固定版本的公開本機測試憑證。請勿用在正式服務。

本專案以個人自用為目標。已在 macOS ARM64 控制端與 Windows x64 被控端測過首張畫面、音訊解碼、雙向檔案傳輸，以及一次登入中傳送 256 MiB 並切換兩次通道。鍵鼠、剪貼簿、多螢幕與跨網路漫遊尚未完整驗證。TURN 目前只支援 UDP。取得不到可用的 ICE 位址時，最多嘗試四次，整體建立期限為 45 秒。單一訊號物件適合小型私人部署。

## 上游與授權

基於 [RustDesk 6bed2a2](https://github.com/rustdesk/rustdesk/tree/6bed2a26909576d981ce1bccee079777ec74efb2) 與 [hbb_common 4aa4ed2](https://github.com/rustdesk/hbb_common/tree/4aa4ed26519b15ede45ca3fa5b955c687b4cd3ae)。本專案採用 [AGPL-3.0](LICENSE)，上游聲明及第三方授權保留於原目錄。

[建置說明](BUILD.md) · [部署說明](DEPLOY.md) · [修改範圍](REGRESSION_SURFACE.md)
