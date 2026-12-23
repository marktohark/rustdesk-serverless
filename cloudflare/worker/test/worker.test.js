import { env, SELF, runInDurableObject, fetchMock } from 'cloudflare:test';
import { afterEach, beforeEach, expect, it } from 'vitest';
beforeEach(()=>fetchMock.activate());
afterEach(()=>fetchMock.deactivate());
it('requires authorization and reports offline peers without a relay redirect',async()=>{
 const noAuth=await SELF.fetch('https://test/v1/connect/123',{headers:{Upgrade:'websocket'}});
 expect(noAuth.status).toBe(401);
 const offline=await SELF.fetch('https://test/v1/connect/123',{headers:{Upgrade:'websocket',Authorization:'Bearer test-private-deployment'}});
 expect(offline.status).toBe(404);
 expect(offline.headers.get('Location')).toBeNull();
 expect(await offline.json()).toEqual({error:'Remote desktop is offline'});
});
it('rejects registration without a valid device signature',async()=>{
 const result=await SELF.fetch('https://test/v1/device/123',{headers:{Upgrade:'websocket',Authorization:'Bearer test-private-deployment'}});
 expect(result.status).toBe(403);
});
it('uses direct-only ICE when usage accounting is unavailable',async()=>{
 const stub=env.SIGNAL.getByName('quota-test');
 await runInDurableObject(stub,async(instance)=>{
  const ice=await instance.ice();
  expect(ice.relay).toBe(false);
  expect(ice.iceServers.flatMap(s=>s.urls).every(u=>u.startsWith('stun:stun.cloudflare.com:'))).toBe(true);
 });
});

it('exposes authenticated policy and applies a lowered budget to cached usage',async()=>{
 const unauthorized=await SELF.fetch('https://test/v1/policy');
 expect(unauthorized.status).toBe(401);
 const response=await SELF.fetch('https://test/v1/policy',{headers:{Authorization:'Bearer test-private-deployment'}});
 expect(response.status).toBe(200);
 expect((await response.json()).relay).toBe(false);
 const stub=env.SIGNAL.getByName('budget-test');
 await runInDurableObject(stub,async(instance,state)=>{
  await state.storage.put('usage',{relay:true,bytes:1000000000000,at:Date.now(),month:new Date().toISOString().slice(0,7),reason:'monthly-budget'});
  expect((await instance.policy()).relay).toBe(false);
 });
});

it('counts monotonic relay reports conservatively without counting repeats twice',async()=>{
 const stub=env.SIGNAL.getByName('report-test');
 await runInDurableObject(stub,async(instance,state)=>{
  await state.storage.put('usage',{relay:true,bytes:100,at:Date.now(),month:new Date().toISOString().slice(0,7),reason:'monthly-budget'});
  for (const bytes of [1000,1000,900,1500]) {
   const result=await instance.report(new Request('https://test/v1/policy',{method:'POST',body:JSON.stringify({session:'report-session',bytes})}));
   expect(result.status).toBe(200);
  }
  const meter=await state.storage.get('meter');
  expect(meter.total).toBe(1500);
  expect((await instance.policy()).estimatedBytes).toBe(4600);
 });
});

it('answers private online-status queries and bounds their size',async()=>{
 const headers={Authorization:'Bearer test-private-deployment'};
 const response=await SELF.fetch('https://test/v1/status',{method:'POST',headers,body:JSON.stringify({ids:['offline-device']})});
 expect(response.status).toBe(200);
 expect(await response.json()).toEqual({online:[]});
 const invalid=await SELF.fetch('https://test/v1/status',{method:'POST',headers,body:JSON.stringify({ids:Array(257).fill('device')})});
 expect(invalid.status).toBe(400);
});

it('does not carry the previous month usage baseline into the new month',async()=>{
 const stub=env.SIGNAL.getByName('month-reset-test');
 await runInDurableObject(stub,async(instance,state)=>{
  await state.storage.put('usage',{bytes:1000000000000,at:Date.now(),month:'2000-01',reason:'monthly-budget'});
  await instance.report(new Request('https://test/v1/policy',{method:'POST',body:JSON.stringify({session:'new-month-session',bytes:100})}));
  const meter=await state.storage.get('meter');
  expect(meter.baseline).toBe(0);
  expect(meter.total).toBe(100);
 });
});
