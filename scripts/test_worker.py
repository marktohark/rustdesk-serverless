#!/usr/bin/env python3
import os,asyncio,base64,json,time,secrets,urllib.request
from pathlib import Path
import websockets
from nacl.signing import SigningKey,VerifyKey

async def main():
 c=json.loads(Path(os.environ.get('RUSTDESK_CF_CREDENTIALS',Path.home()/'.config/rustdesk-cf/credentials.json')).read_text())
 url=c['worker_url'].rstrip('/').replace('https:','wss:')
 auth={'Authorization':'Bearer '+c['client_token']}
 key=SigningKey.generate();device='probe_'+secrets.token_hex(5)
 ts=str(int(time.time()));b64=lambda b:base64.b64encode(b).decode()
 headers={**auth,'X-Device-Key':b64(key.verify_key.encode()),'X-Device-Time':ts,'X-Device-Proof':b64(key.sign(f'rustdesk-cf-v1:{device}:{ts}'.encode()).signature)}
 async def rejected(path,headers,code):
  try:
   async with websockets.connect(url+path,additional_headers=headers): raise AssertionError('Unexpected connection')
  except websockets.exceptions.InvalidStatus as e: assert e.response.status_code==code,e.response.status_code
 await rejected('/v1/connect/nonexistent',{},401)
 await rejected('/v1/connect/nonexistent',auth,404)
 await rejected('/v1/device/'+device,{**headers,'X-Device-Proof':b64(bytes(64))},403)
 async with websockets.connect(url+'/v1/device/'+device,additional_headers=headers) as host:
  assert json.loads(await host.recv())['type']=='registered'
  request=urllib.request.Request(c['worker_url'].rstrip('/')+'/v1/status',data=json.dumps({'ids':[device,'nonexistent']}).encode(),headers={**auth,'Content-Type':'application/json','User-Agent':'rustdesk-cf-research/0.1'})
  with urllib.request.urlopen(request) as response: assert json.load(response)['online']==[device]
  async with websockets.connect(url+'/v1/connect/'+device,additional_headers=auth) as client:
   ready=json.loads(await client.recv());assert ready['type']=='ready',ready.get('error')
   signed=base64.b64decode(ready['signedId']);pk=base64.b64decode(ready['rootKey'])
   verified=VerifyKey(pk).verify(signed);assert key.verify_key.encode() in verified
   assert ready['iceServers'];print('ICE policy:', 'TURN only' if ready['relay'] else 'direct only')
   await client.send(json.dumps({'type':'offer','sdp':'test-sdp'}));offer=json.loads(await host.recv());assert offer['sdp']=='test-sdp'
   sid=offer['sid']
   await host.send(json.dumps({'type':'answer','sid':sid,'sdp':'test-answer'}));assert json.loads(await client.recv())['sdp']=='test-answer'
   await client.send(json.dumps({'type':'ice','candidate':'test-candidate'}));assert json.loads(await host.recv())['candidate']=='test-candidate'
   await host.send('ping');assert await host.recv()=='pong'
   await host.send(json.dumps({'type':'error','sid':sid,'code':'ice-unavailable','error':'Remote WebRTC connection failed'}));assert json.loads(await client.recv())['code']=='ice-unavailable'
 print('PASS: authorization, offline error, identity proof, signed identity, TURN credentials, offer/answer/ICE, heartbeat, online status, typed ICE errors')
asyncio.run(main())
