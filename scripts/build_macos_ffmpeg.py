#!/usr/bin/env python3
"""Build the pinned upstream FFmpeg port and expose installed Homebrew dependencies."""
from pathlib import Path
import urllib.request,hashlib,tarfile,subprocess,shutil
root=Path(__file__).resolve().parents[1]
port=root/'rustdesk/res/vcpkg/ffmpeg'
archive=Path('/tmp/rustdesk-ffmpeg-7.1.1.tar.gz')
if not archive.exists():
 with urllib.request.urlopen('https://codeload.github.com/FFmpeg/FFmpeg/tar.gz/n7.1.1') as r:archive.write_bytes(r.read())
assert hashlib.sha512(archive.read_bytes()).hexdigest()=='6b9a5ee501be41d6abc7579a106263b31f787321cbc45dedee97abf992bf8236cdb2394571dd256a74154f4a20018d429ae7e7f0409611ddc4d6f529d924d175'
build=root/'build/macos-ffmpeg';build.mkdir(exist_ok=True)
source=build/'FFmpeg-n7.1.1'
if source.exists():shutil.rmtree(source)
with tarfile.open(archive) as t:t.extractall(build,filter='data')
text=(port/'portfile.cmake').read_text()
patches=text.split('    PATCHES\n',1)[1].split('\n)',1)[0]
for line in patches.splitlines():
 name=line.strip().split()[0]
 subprocess.run(['patch','-p1','-i',str(port/name)],cwd=source,check=True)
options=text.split('set(OPTIONS "',1)[1].split('\n")',1)[0].replace('\\','').split()
options+=['--disable-autodetect','--enable-videotoolbox','--enable-encoder=h264_videotoolbox,hevc_videotoolbox','--enable-hwaccel=h264_videotoolbox,hevc_videotoolbox']
prefix=root/'build/mac-native-deps/installed/arm64-osx'
subprocess.run(['./configure',f'--prefix={prefix}',*options],cwd=source,check=True)
subprocess.run(['make','-j8'],cwd=source,check=True)
subprocess.run(['make','install'],cwd=source,check=True)
for name in ['opus','libvpx','aom','libyuv']:
 base=Path('/opt/homebrew/Cellar')/name
 package=sorted(x for x in base.iterdir() if x.is_dir())[-1]
 for directory in ['lib','include']:
  for entry in (package/directory).iterdir():
   target=prefix/directory/entry.name
   if not target.exists():target.symlink_to(entry)
print('MAC_FFMPEG_READY',prefix)
