#!/usr/bin/env python3
import argparse
"""Deploy using ~/.config/rustdesk-cf/credentials.json; never print credentials."""
import json, os, secrets, urllib.request, urllib.error
from pathlib import Path
from nacl.signing import SigningKey

root=Path(__file__).resolve().parents[1]
path=Path(os.environ.get('RUSTDESK_CF_CREDENTIALS',str(Path.home()/'.config/rustdesk-cf/credentials.json')))
if root in path.resolve().parents:
 raise SystemExit('Keep the credentials file outside the repository.')
path.chmod(0o600)
c=json.loads(path.read_text())
for field in ('account_id','worker_name','deploy_api_token','turn_key_id','turn_key_secret','runtime_api_token'):
 if not c.get(field): raise SystemExit('Missing setting: '+field)
if 'client_token' not in c: c['client_token']=secrets.token_urlsafe(32)
if 'identity_seed' not in c: c['identity_seed']=SigningKey.generate().encode().hex()
path.write_text(json.dumps(c,indent=2));os.chmod(path,0o600)
import base64
b64=lambda b:base64.b64encode(b).decode()
b64url=lambda b:base64.urlsafe_b64encode(b).decode().rstrip('=')
k=SigningKey(bytes.fromhex(c['identity_seed']))
base=f"https://api.cloudflare.com/client/v4/accounts/{c['account_id']}/workers/scripts/{c['worker_name']}"
def request(url,method='GET',body=None,ctype='application/json',allow_missing=False):
 r=urllib.request.Request(url,method=method,data=body,headers={'Authorization':'Bearer '+c['deploy_api_token'],'Content-Type':ctype,'User-Agent':'rustdesk-cf-research/0.1'})
 try:
  with urllib.request.urlopen(r,timeout=60) as res:data=json.load(res)
 except urllib.error.HTTPError as e:
  if e.code==404 and allow_missing:return {}
  data=json.load(e);print('Cloudflare request failed:',e.code,[x.get('code') for x in data.get('errors',[])]);raise SystemExit(1)
 if not data.get('success'): raise RuntimeError('Cloudflare deployment rejected')
 return data.get('result')
settings=request(base+'/settings',allow_missing=True)
existing=settings.get('bindings',[])
parser=argparse.ArgumentParser()
parser.add_argument('--budget-bytes',default='950000000000',type=str)
parser.add_argument('--credential-ttl',default='3600',type=str)
args=parser.parse_args()
metadata={'main_module':'index.js','compatibility_date':'2025-01-01','keep_bindings':['secret_text'], 'bindings':[
 {'type':'durable_object_namespace','name':'BOOTSTRAP_STATE','class_name':'BootstrapState'},
 {'type':'durable_object_namespace','name':'SIGNAL','class_name':'Signal'},
 {'type':'plain_text','name':'TURN_MONTHLY_BUDGET_BYTES','text':args.budget_bytes},
 {'type':'plain_text','name':'TURN_CREDENTIAL_TTL','text':args.credential_ttl}]}
if not any(x.get('name')=='SIGNAL' for x in existing):
 if any(x.get('name')=='BOOTSTRAP_STATE' for x in existing):
  metadata['migrations']={'old_tag':'v1','new_tag':'v2','new_sqlite_classes':['Signal']}
 else:
  metadata['migrations']={'new_tag':'v2','new_sqlite_classes':['BootstrapState','Signal']}
boundary='rustdesk-'+secrets.token_hex(12)
parts=[]
for name,filename,ctype,content in [('metadata',None,'application/json',json.dumps(metadata).encode()),('index.js','index.js','application/javascript+module',(root/'cloudflare/worker/src/index.js').read_bytes())]:
 disposition=f'Content-Disposition: form-data; name="{name}"'+(f'; filename="{filename}"' if filename else '')
 parts.append(f'--{boundary}\r\n{disposition}\r\nContent-Type: {ctype}\r\n\r\n'.encode()+content+b'\r\n')
body=b''.join(parts)+f'--{boundary}--\r\n'.encode()
request(base,'PUT',body,'multipart/form-data; boundary='+boundary)
values={'CLIENT_TOKEN':c['client_token'],'TURN_KEY_ID':c['turn_key_id'],'TURN_KEY_API_TOKEN':c['turn_key_secret'],'RUNTIME_API_TOKEN':c['runtime_api_token'],'ACCOUNT_ID':c['account_id'],'IDENTITY_PUBLIC_KEY':b64(k.verify_key.encode()),'IDENTITY_JWK':json.dumps({'kty':'OKP','crv':'Ed25519','x':b64url(k.verify_key.encode()),'d':b64url(k.encode())})}
for name,value in values.items():request(base+'/secrets','PUT',json.dumps({'name':name,'text':value,'type':'secret_text'}).encode())
request(base+'/subdomain','POST',json.dumps({'enabled':True}).encode())
sub=request(f"https://api.cloudflare.com/client/v4/accounts/{c['account_id']}/workers/subdomain")
c['worker_url']=f"https://{c['worker_name']}.{sub['subdomain']}.workers.dev"
path.write_text(json.dumps(c,indent=2));path.chmod(0o600)
print('Worker deployed; signaling and credential secrets configured.')
