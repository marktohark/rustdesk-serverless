# RustDesk Serverless

**English** · [繁體中文](README.zh-TW.md)

Run your own remote desktop service on Cloudflare with no VPS to maintain. This independent RustDesk fork uses Cloudflare’s free allowances to keep personal deployments free or low-cost. Each operator deploys a private Worker and uses their own Cloudflare account.

The desktop apps keep RustDesk’s native UI, login, video codecs, audio, input and file-transfer protocols. A WebRTC DataChannel carries the session. The Worker handles signaling and usage policy. **Desktop traffic never passes through the Worker or Durable Object.**

## How it works

```mermaid
flowchart TD
    H[Windows host] -->|Register device over WSS| W[Worker + SQLite Durable Object]
    C[Controller] -->|Request device ID| W
    W --> Q{TURN budget available?}
    Q -->|Yes| T[Issue short-lived TURN credentials]
    Q -->|No or usage unavailable| P[Offer STUN for direct ICE]
    T --> S[Exchange SDP and ICE via Worker]
    P --> S
    S --> A[Verify peer and perform RustDesk login]
    A --> D[Native session over WebRTC DataChannel]
    D -->|Relay route| R[Cloudflare TURN]
    D -->|Direct route| B[Peer to peer]
    R -->|Renew credentials or switch to direct| M[Open replacement channel and replay unacknowledged data]
    M --> D
```

1. The host signs its registration. The Durable Object pins its device key and keeps the signaling WebSocket available using hibernation.
2. The controller requests a device by ID. Both apps need the deployment access token. RustDesk still checks the desktop password or host approval.
3. With budget available, both ends use TURN. If usage is unavailable or the budget is exhausted, they attempt a direct connection using STUN. Direct connectivity depends on both networks.
4. The controller checks policy about every 30 seconds. A replacement channel can take over during credential renewal or a switch to direct mode without a new desktop login. A failed handover ends the session with an error.

**A configured Worker URL disables fallback to public or private RustDesk relays.** An offline host or a failed connection produces an error. Clear the URL to restore upstream routing.

## Free allowances and costs

Checked December 23, 2026. Allowances apply to the Cloudflare account, not to each installation.

| Service | Included usage | What matters here |
| --- | --- | --- |
| [Realtime TURN](https://developers.cloudflare.com/realtime/pricing/) | First 1,000 GB of shared Realtime egress per month | Additional egress costs US$0.05/GB. Other Realtime traffic can use this allowance. |
| [Workers Free](https://developers.cloudflare.com/workers/platform/pricing/) | 100,000 requests/day, 10 ms CPU per invocation | Signaling, status and policy requests |
| [Durable Objects Free](https://developers.cloudflare.com/durable-objects/platform/pricing/) | 100,000 requests/day and 13,000 GB-s/day | SQLite storage includes 5 million row reads/day, 100,000 row writes/day and 5 GB total. Exceeding free limits can interrupt service. |

At 8 hours/day for 30 days, **1 Mbps of average metered TURN egress is about 108 GB/month**. At 5 Mbps it is about 540 GB. Use Cloudflare egress, not the source video bitrate.

The default **950 GB** threshold is a precaution, not a billing cap. The Worker refreshes account TURN usage about every five minutes and takes the higher of that figure and a monthly baseline plus three times reported relay payload. This estimate can switch to direct mode early. Delayed reports, traffic from other applications and billing period differences can still cause charges. A direct session stays direct until it ends.

## Deploy your own instance

1. Enable workers.dev and Realtime TURN on your account. Create a TURN key and a Workers deployment token scoped to the target account. Use a separate read-only analytics token for usage queries.
2. Install Python 3.12+ and run `python3 -m pip install pynacl websockets` in a virtual environment. Create a private JSON file **outside the checkout** at `~/.config/rustdesk-cf/credentials.json` or set `RUSTDESK_CF_CREDENTIALS` to its path.

```json
{
  "account_id": "<account ID>",
  "worker_name": "<unique Worker name>",
  "deploy_api_token": "<Workers deployment token>",
  "runtime_api_token": "<account analytics read-only token>",
  "turn_key_id": "<TURN key ID>",
  "turn_key_secret": "<TURN API token>"
}
```

3. Run `python3 scripts/deploy_worker.py` from the repository root. It provisions the Worker and SQLite Durable Objects, sets secrets and writes the generated client token, identity seed and URL back to the private file. Back it up securely. Reuse it for upgrades. The default TURN credential lifetime is one hour.
4. [Build both modified clients](BUILD.md). In **Settings → Network → Cloudflare Worker**, enter only `worker_url` and `client_token` on both devices. Disable upstream auto-updates to keep the fork installed. Start the host, then connect by ID using your normal RustDesk login.

## Repository layout

| Path | Purpose |
| --- | --- |
| [rustdesk/](rustdesk/) | Modified native RustDesk and Flutter desktop apps |
| [cf_backend.rs](rustdesk/src/cf_backend.rs) · [cf_transport.rs](rustdesk/src/cf_transport.rs) | Signaling, ICE policy, retries and continuous transport across channel changes |
| [rustdesk/libs/hbb_common/](rustdesk/libs/hbb_common/) | Modified shared library included directly in this tree |
| [cloudflare/worker/](cloudflare/worker/) | Worker, Durable Object, Wrangler configuration and tests |
| [scripts/](scripts/) | Deployment, live smoke test, build helpers and optional upstream test fixtures |
| [bridges/](bridges/) | Platform-specific generated Flutter bridge sources for this baseline |

## Verification

Run `npm --prefix cloudflare/worker ci` and `npm --prefix cloudflare/worker test` for local Worker tests. After deployment, `python3 scripts/test_worker.py` checks signaling against your instance. For upstream common proxy tests only, run `python3 scripts/fetch_test_fixtures.py` to fetch the pinned public localhost fixtures. Never use those test credentials in production.

## Limitations

Personal-use prototype tested with a macOS ARM64 controller and Windows x64 host. Tests covered first-frame reception, audio decoding, bidirectional files and a 256 MiB transfer across two channel changes with one login. Full input, clipboard, multi-monitor behavior and cross-network roaming have not been exhaustively tested. TURN currently uses UDP only. If ICE returns no usable candidates, up to four attempts can take up to 45 seconds in total. The single signaling object is intended for small private deployments.

## Upstream

Based on [RustDesk 6bed2a2](https://github.com/rustdesk/rustdesk/tree/6bed2a26909576d981ce1bccee079777ec74efb2) and [hbb_common 4aa4ed2](https://github.com/rustdesk/hbb_common/tree/4aa4ed26519b15ede45ca3fa5b955c687b4cd3ae). This independent project is distributed under [AGPL-3.0](LICENSE). Upstream notices and third-party licenses remain in their respective directories.

[Build notes](BUILD.md) · [部署說明](DEPLOY.md) · [修改範圍](REGRESSION_SURFACE.md)
