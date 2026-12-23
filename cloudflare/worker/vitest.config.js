import { defineWorkersConfig } from '@cloudflare/vitest-pool-workers/config';
export default defineWorkersConfig({test:{poolOptions:{workers:{isolatedStorage:false,wrangler:{configPath:'./wrangler.jsonc'},miniflare:{bindings:{CLIENT_TOKEN:'test-private-deployment',TURN_MONTHLY_BUDGET_BYTES:'1000'}}}}}});
