#!/usr/bin/env python3
"""Package the native test build, using bundle-relative dylib paths."""
from pathlib import Path
import subprocess,shutil,os,sys,plistlib,re
root=Path(__file__).resolve().parents[1]
app=root/'dist/macos/RustDesk.app'
exe=app/'Contents/MacOS/RustDesk'
for line in subprocess.check_output(['ps','-axo','pid=,command=']).decode().splitlines():
 pid,_,command=line.strip().partition(' ')
 if command.startswith(str(exe)): os.kill(int(pid),15)
if '--refresh-ui' in sys.argv:
 source=root/'build/macos-source/flutter/build/macos/Build/Products/Release/RustDesk.app'
 if app.exists():shutil.rmtree(app)
 shutil.copytree(source,app,symlinks=True)
lib=app/'Contents/Frameworks/liblibrustdesk.dylib'
profile='release' if '--release' in sys.argv else 'debug'
source=root/f'rustdesk/target/{profile}/liblibrustdesk.dylib'
if lib.exists(): lib.chmod(0o755)
shutil.copy2(source,lib)
# Xcode records Cargo's absolute install name unless rewritten after linking.
linked=subprocess.check_output(['otool','-L',str(exe)]).decode().splitlines()
for line in linked:
 name=line.strip().split(' (')[0]
 if name.endswith('/liblibrustdesk.dylib') and not name.startswith('@'):
  subprocess.run(['install_name_tool','-change',name,'@rpath/liblibrustdesk.dylib',str(exe)],check=True)
subprocess.run(['install_name_tool','-id','@rpath/liblibrustdesk.dylib',str(lib)],check=True)
vmaf=app/'Contents/Frameworks/libvmaf.3.dylib'
if vmaf.exists():vmaf.chmod(0o755)
shutil.copy2('/opt/homebrew/opt/libvmaf/lib/libvmaf.3.dylib',vmaf)
subprocess.run(['install_name_tool','-change','/opt/homebrew/opt/libvmaf/lib/libvmaf.3.dylib','@loader_path/libvmaf.3.dylib',str(lib)],check=True)
# The native library and bundled Homebrew dylib can require a newer OS than Flutter.
minimum=[]
for binary in [exe,lib,vmaf]:
 load_commands=subprocess.check_output(['otool','-l',str(binary)]).decode()
 minimum.extend(tuple(map(int,x.split('.'))) for x in re.findall(r'\bminos ([0-9.]+)',load_commands))
info=app/'Contents/Info.plist'
metadata=plistlib.loads(info.read_bytes())
if minimum:metadata['LSMinimumSystemVersion']='.'.join(map(str,max(minimum)))
info.write_bytes(plistlib.dumps(metadata,sort_keys=False))
subprocess.run(['codesign','--force','--deep','--sign','-',str(app)],check=True)
if '--launch' in sys.argv:
 log=open('/tmp/rustdesk-mac-runtime.log','w');os.chmod('/tmp/rustdesk-mac-runtime.log',0o600)
 subprocess.Popen([str(exe)],stdout=log,stderr=subprocess.STDOUT,start_new_session=True)
print('Packaged:',app)
