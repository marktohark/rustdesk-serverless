import { DurableObject } from 'cloudflare:workers';

const enc = new TextEncoder();
const decode = s => Uint8Array.from(atob(s), c => c.charCodeAt(0));
const encode = b => btoa(String.fromCharCode(...new Uint8Array(b)));
const reply = (error, status = 400) => Response.json({error}, {status});
const validId = id => /^[a-zA-Z0-9_-]{1,64}$/.test(id);
const send = (ws, message) => ws.send(JSON.stringify(message));

export class BootstrapState extends DurableObject {
  async fetch() { return Response.json({ok:true}); }
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === '/health' && request.method === 'GET') {
      return Response.json({service:'rustdesk-cf', protocol:1, ok:true});
    }
    if (!env.CLIENT_TOKEN || request.headers.get('Authorization') !== `Bearer ${env.CLIENT_TOKEN}`) {
      return reply('Worker authorization failed', 401);
    }
    if ((url.pathname === '/v1/policy' && ['GET','POST'].includes(request.method)) || (url.pathname === '/v1/status' && request.method === 'POST')) {
      return env.SIGNAL.getByName('deployment').fetch(request);
    }
    if (request.method !== 'GET' || request.headers.get('Upgrade')?.toLowerCase() !== 'websocket') {
      return reply('WebSocket upgrade required', 426);
    }
    if (!/^\/v1\/(device|connect)\/[a-zA-Z0-9_-]{1,64}$/.test(url.pathname)) {
      return reply('Unknown endpoint', 404);
    }
    return env.SIGNAL.getByName('deployment').fetch(request);
  }
};

export class Signal extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair('ping', 'pong'));
  }

  async policy() {
    const month=new Date().toISOString().slice(0,7);
    const cached = await this.ctx.storage.get('usage');
    if (cached && cached.month === month && Date.now() - cached.at < 300000) {
      return this.budget(cached);
    }
    // A failed/stale usage query must not enable unbounded paid relay traffic.
    let policy = {relay:false, at:Date.now(), month, reason:'usage-unavailable'};
    if (this.env.RUNTIME_API_TOKEN && this.env.ACCOUNT_ID) {
      const now = new Date().toISOString().slice(0,10);
      const start = `${now.slice(0,7)}-01`;
      try {
        const res = await fetch('https://api.cloudflare.com/client/v4/graphql', {
          method:'POST', headers:{Authorization:`Bearer ${this.env.RUNTIME_API_TOKEN}`, 'Content-Type':'application/json'},
          body:JSON.stringify({query:`query { viewer { accounts(filter:{accountTag:"${this.env.ACCOUNT_ID}"}) { callsTurnUsageAdaptiveGroups(limit:10000,filter:{date_geq:"${start}",date_leq:"${now}"}) { sum { egressBytes } } } } }`}),
          signal:AbortSignal.timeout(10000)
        });
        const data = await res.json();
        const rows = data.data?.viewer?.accounts?.[0]?.callsTurnUsageAdaptiveGroups;
        if (!res.ok || data.errors?.length || !Array.isArray(rows)) throw new Error('usage');
        const bytes = rows.reduce((n, r) => n + Number(r.sum.egressBytes), 0);
        if (!Number.isFinite(bytes)) throw new Error('usage');
        policy = {relay:bytes < Number(this.env.TURN_MONTHLY_BUDGET_BYTES || 950000000000), at:Date.now(), month, bytes, reason:'monthly-budget'};
      } catch { /* Return direct-only when accounting is unavailable. */ }
    }
    await this.ctx.storage.put('usage', policy);
    return this.budget(policy);
  }

  async budget(policy) {
    const meter=await this.ctx.storage.get('meter');
    const month=new Date().toISOString().slice(0,7);
    const estimated=meter?.month === month ? meter.baseline + meter.total*3 : 0;
    const bytes=Math.max(policy.bytes || 0,estimated);
    return {...policy, estimatedBytes:estimated, relay:policy.reason === 'monthly-budget' && bytes < Number(this.env.TURN_MONTHLY_BUDGET_BYTES || 950000000000)};
  }

  async report(request) {
    const raw=await request.text();
    if (raw.length>1024) return reply('Usage report too large',413);
    let report;
    try {report=JSON.parse(raw);} catch {return reply('Invalid usage report');}
    if (typeof report.session !== 'string' || !/^[a-zA-Z0-9-]{1,64}$/.test(report.session) || !Number.isSafeInteger(report.bytes) || report.bytes<0) return reply('Invalid usage report');
    const month=new Date().toISOString().slice(0,7);
    let meter=await this.ctx.storage.get('meter');
    if (!meter || meter.month !== month) {
      const usage=await this.ctx.storage.get('usage');
      meter={month,baseline:usage?.month === month ? usage.bytes || 0 : 0,total:0,sessions:{}};
    }
    const old=Object.hasOwn(meter.sessions,report.session) ? meter.sessions[report.session] : 0;
    if (Object.keys(meter.sessions).length>=4096 && !Object.hasOwn(meter.sessions,report.session)) return reply('Monthly session accounting limit reached',429);
    meter.total+=Math.max(0,report.bytes-old);
    meter.sessions[report.session]=Math.max(old,report.bytes);
    await this.ctx.storage.put('meter',meter);
    return Response.json(await this.policy());
  }

  async ice() {
    const policy = await this.policy();
    if (!policy.relay) return {relay:false, iceServers:[{urls:['stun:stun.cloudflare.com:3478']}], reason:policy.reason};
    const res = await fetch(`https://rtc.live.cloudflare.com/v1/turn/keys/${this.env.TURN_KEY_ID}/credentials/generate-ice-servers`, {
      method:'POST', headers:{Authorization:`Bearer ${this.env.TURN_KEY_API_TOKEN}`, 'Content-Type':'application/json'},
      body:JSON.stringify({ttl:Number(this.env.TURN_CREDENTIAL_TTL || 3600)}), signal:AbortSignal.timeout(10000)
    });
    if (!res.ok) throw new Error('Cloudflare TURN credential request failed');
    const data = await res.json();
    if (!Array.isArray(data.iceServers) || !data.iceServers.some(s => s.urls?.some(u => u.startsWith('turn:') || u.startsWith('turns:')))) throw new Error('Invalid TURN response');
    return {relay:true, iceServers:data.iceServers, expiresIn:Number(this.env.TURN_CREDENTIAL_TTL || 3600)};
  }

  async identity(id, publicKey) {
    // IdPk protobuf: id=1 (ASCII <=64), pk=2 (32 bytes); signed-message format is
    // Ed25519 signature followed by protobuf, matching RustDesk's existing verifier.
    const bytes = new Uint8Array([10,id.length,...enc.encode(id),18,32,...decode(publicKey)]);
    const key = await crypto.subtle.importKey('jwk', JSON.parse(this.env.IDENTITY_JWK), {name:'Ed25519'}, false, ['sign']);
    const signature = new Uint8Array(await crypto.subtle.sign('Ed25519', key, bytes));
    return {signedId:encode(new Uint8Array([...signature,...bytes])), rootKey:this.env.IDENTITY_PUBLIC_KEY};
  }

  async fetch(request) {
    if (new URL(request.url).pathname === '/v1/status') {
      const raw=await request.text();
      if(raw.length>32768) return reply('Status request too large',413);
      let ids;
      try {ids=JSON.parse(raw).ids;} catch {return reply('Invalid status request');}
      if(!Array.isArray(ids) || ids.length>256 || !ids.every(id=>typeof id==='string' && validId(id))) return reply('Invalid device IDs');
      return Response.json({online:ids.filter(id=>this.ctx.getWebSockets(`device:${id}`).length>0)});
    }
    if (new URL(request.url).pathname === '/v1/policy') {
      if (request.method === 'POST') return this.report(request);
      return Response.json(await this.policy());
    }
    const [, , role, id] = new URL(request.url).pathname.split('/');
    if (!validId(id)) return reply('Invalid device ID');
    if (this.ctx.getWebSockets().length >= 128) return reply('Deployment connection limit reached',429);
    if (role === 'device') {
      const pk = request.headers.get('X-Device-Key');
      const ts = request.headers.get('X-Device-Time');
      const proof = request.headers.get('X-Device-Proof');
      try {
        if (Math.abs(Date.now()/1000 - Number(ts)) > 120 || !/^\d+$/.test(ts)) throw new Error('time');
        const key = await crypto.subtle.importKey('raw', decode(pk), {name:'Ed25519'}, false, ['verify']);
        if (!await crypto.subtle.verify('Ed25519', key, decode(proof), enc.encode(`rustdesk-cf-v1:${id}:${ts}`))) throw new Error('proof');
      } catch { return reply('Device proof rejected',403); }
      const previous = await this.ctx.storage.get(`device:${id}`);
      if (previous && previous !== pk) return reply('Device ID belongs to another key',409);
      await this.ctx.storage.put(`device:${id}`,pk);
      for (const old of this.ctx.getWebSockets(`device:${id}`)) old.close(4001,'Replaced by same device');
      const pair = new WebSocketPair();
      this.ctx.acceptWebSocket(pair[1],[`device:${id}`]);
      pair[1].serializeAttachment({role,id,count:0,since:Date.now()});
      send(pair[1],{type:'registered',protocol:1});
      return new Response(null,{status:101,webSocket:pair[0]});
    }
    const host = this.ctx.getWebSockets(`device:${id}`)[0];
    const pk = await this.ctx.storage.get(`device:${id}`);
    if (!host || !pk) return reply('Remote desktop is offline',404);
    let ice;
    try { ice = await this.ice(); } catch { return reply('Cloudflare TURN unavailable',502); }
    const identity = await this.identity(id,pk);
    const sid = crypto.randomUUID();
    const pair = new WebSocketPair();
    this.ctx.acceptWebSocket(pair[1],[`session:${sid}`,`target:${id}`]);
    pair[1].serializeAttachment({role:'connect',id,sid,ice,peerIp:request.headers.get('CF-Connecting-IP') || '0.0.0.0',count:0,since:Date.now()});
    send(pair[1],{type:'ready',sid,...ice,...identity});
    return new Response(null,{status:101,webSocket:pair[0]});
  }

  async webSocketMessage(ws, raw) {
    try {
      if (typeof raw !== 'string' || raw.length > 65536) throw new Error('Invalid signaling message');
      const a = ws.deserializeAttachment();
      if (Date.now()-a.since > 60000) { a.since=Date.now(); a.count=0; }
      if (++a.count > 512) throw new Error('Signaling rate exceeded');
      const msg = JSON.parse(raw);
      if (!['offer','answer','ice','error','done'].includes(msg.type)) throw new Error('Unknown message');
      let other;
      if (a.role === 'connect') {
        if (!['offer','ice','done'].includes(msg.type)) throw new Error('Invalid controller message');
        if (msg.type === 'offer') {
          if (a.offered || typeof msg.sdp !== 'string') throw new Error('Duplicate or invalid offer');
          if (msg.resume != null && (typeof msg.resume !== 'string' || msg.resume.length > 64)) throw new Error('Invalid resume session');
          a.offered=true;
          msg.ice=a.ice;
          msg.peerIp=a.peerIp;
        }
        msg.sid=a.sid;
        other=this.ctx.getWebSockets(`device:${a.id}`)[0];
      } else {
        if (!['answer','ice','error','done'].includes(msg.type)) throw new Error('Invalid device message');
        if (typeof msg.sid !== 'string' || msg.sid.length > 64) throw new Error('Invalid session');
        other=this.ctx.getWebSockets(`session:${msg.sid}`)[0];
        if (other && other.deserializeAttachment().id !== a.id) throw new Error('Session owner mismatch');
      }
      ws.serializeAttachment(a);
      if (other) send(other,msg);
      else if (msg.type !== 'done') send(ws,{type:'error',sid:msg.sid,error:'Signaling peer disconnected'});
    } catch (e) { send(ws,{type:'error',error:e.message}); ws.close(1008,'Invalid signaling'); }
  }

  async webSocketClose(ws, code) {
    const a=ws.deserializeAttachment();
    if (a?.role === 'device') {
      for (const controller of this.ctx.getWebSockets(`target:${a.id}`)) send(controller,{type:'error',error:'Remote signaling disconnected'});
    } else if (a?.sid) {
      for (const host of this.ctx.getWebSockets(`device:${a.id}`)) send(host,{type:'done',sid:a.sid});
    }
    ws.close(code === 1000 ? 1000 : 1001);
  }
  async webSocketError(ws) { ws.close(1011,'Signaling error'); }
}
