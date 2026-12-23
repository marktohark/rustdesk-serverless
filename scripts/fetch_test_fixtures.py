"""Restore upstream localhost fixtures only when running common's proxy tests."""
from pathlib import Path
from urllib.request import urlopen
from hashlib import sha256

base = 'https://raw.githubusercontent.com/rustdesk/hbb_common/4aa4ed26519b15ede45ca3fa5b955c687b4cd3ae/tests/data/'
target = Path(__file__).resolve().parents[1] / 'rustdesk/libs/hbb_common/tests/data'
target.mkdir(parents=True, exist_ok=True)
for name, expected in {
    'websocket-cert.pem': 'ddc7293a61f20ae6aee61d940a72a9994e3d2a7f35b025e7eeffbecfcd10ca71',
    'websocket-key.pem': '95cf7a0a6890435c98bb3f644678d4fd20d80ff4a296d438a515802e233c6ec9',
}.items():
    with urlopen(base + name, timeout=30) as response:
        data = response.read()
    if sha256(data).hexdigest() != expected:
        raise SystemExit('Unexpected upstream test fixture')
    (target / name).write_bytes(data)
