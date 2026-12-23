# 私人部署與操作

兩端都必須使用本專案的修改版 RustDesk。設定 → 網路 → Cloudflare Worker：填入同一 Worker HTTPS 網址與部署存取 token。保留 RustDesk 原本的桌面密碼／授權方式；Worker token 不能代替桌面登入。

Worker 網址非空時不會回退其他 relay。沒有 ICE 候選位址時，只對同一 Worker 做最多四次建立嘗試，整體上限 45 秒；授權或離線錯誤直接回報。要回到原版行為，清空此網址。初次連線前先讓被控端上線註冊。原有 IP 白名單使用 Worker 看到的來源公網 IP 作檢查；若原本只列出 LAN 位址，需調整該設定。

## 部署 Worker

Python 需 `pynacl`。私有檔案預設為 `~/.config/rustdesk-cf/credentials.json`，權限 600；也可用環境變數 `RUSTDESK_CF_CREDENTIALS` 指定。必填欄位：

```json
{
  "account_id": "自己的 Cloudflare account ID",
  "worker_name": "自己的 Worker 名稱",
  "deploy_api_token": "有部署權限的 token",
  "turn_key_id": "自己的 TURN key ID",
  "turn_key_secret": "自己的 TURN API token",
  "runtime_api_token": "帳戶分析唯讀 token"
}
```

執行 `python scripts/deploy_worker.py`。程式會產生部署存取 token 與身分簽章金鑰，建立／更新 Worker 和 DO，寫入 secrets，啟用 workers.dev，將 `worker_url` 保存回私有檔案。不會將憑證印到終端機。首次帳戶須已啟用 workers.dev 子網域；DO SQLite 與 TURN 服務須在該帳戶可用。

客戶端只填 `worker_url` 和 `client_token`。不要把部署 API token 或 TURN API token 填進客戶端。備份私有設定中的 `identity_seed`；它是部署的持續身分。

公開版部署腳本要求提供獨立的唯讀 runtime_api_token。部署 token 只供本機部署使用。

## 成本政策

預設 `TURN_MONTHLY_BUDGET_BYTES=950000000000`、`TURN_CREDENTIAL_TTL=3600`。部署腳本可用 `--budget-bytes`、`--credential-ttl` 調整；正常重新部署時請帶入想保留的值。

有預算時強制 TURN；不足時只提供 STUN。客戶端每 30 秒回報累積中繼資料量並查詢政策。DO 每最多 5 分鐘更新帳戶 TURN 統計，合併較保守的本機流量估算：原始資料量乘 3，預留雙重中繼與協定成本。估算可能提早停用；它不是帳單硬上限，也不能替其他未使用本客戶端的流量作即時保證。

憑證續期與額度切換使用新 DataChannel 交接，保留同一 RustDesk 會話。直連接替失敗時顯示錯誤並結束，不繼續付費中繼。工作階段已切成直連後維持直連；新的工作階段再依最新政策選擇。

目前支援 CF TURN UDP。上游函式庫尚未實作 TURN TCP／TLS 路徑，即使憑證 API 回傳這些 URL，也不能當作可用。

## 測試工具

- `npm --prefix cloudflare/worker ci`、`npm --prefix cloudflare/worker test`：Worker 測試。
- `python scripts/test_worker.py`：已部署 Worker 的真實訊號與憑證測試，需 `websockets`、`pynacl`。
- common 的 `cf_turn_probe` example：真實 TURN、訊息分片與回傳驗證。憑證 JSON 必須存放在 repo 外。
- 原生 `cf_transport::tests`：雙向傳輸與三次通道交接；環境變數 `CF_TEST_ICE_FILE` 指向短期 ICE JSON 時，第一條路徑強制真實 TURN，接著改為直連。

自架版請關閉原版自動更新，以免被官方二進位檔覆蓋。此專案保留上游 AGPL 授權義務；散布修改版時一併提供對應來源。

TURN UDP 端點依 [Cloudflare 官方服務位址](https://developers.cloudflare.com/realtime/turn/) 使用 3478／443；STUN 使用 3478。實測連線限制與未完成的 UI 操作驗證見 [README](README.md#limitations)。
