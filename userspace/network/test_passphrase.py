"""Cross-check the actual native-port source against Python's PBKDF2."""
import hashlib
import subprocess
import sys

tool = sys.argv[1]
for ssid, password in [
    ("IEEE", "password"),
    ('a"b\\c', "8letters!"),
    ("x" * 32, "Z" * 63),
    ("Mirage", "a space is OK"),
]:
    output = subprocess.check_output([tool, ssid], input=(password+"\n").encode()).decode()
    psk = hashlib.pbkdf2_hmac("sha1", password.encode(), ssid.encode(), 4096, 32).hex()
    assert output == f"network={{\n\tssid={ssid.encode().hex()}\n\tpsk={psk}\n}}\n", output
for ssid, password in [("", "password"), ("x"*33, "password"), ("IEEE","short"), ("IEEE","x"*64), ("IEEE","1234567\x01")]:
    assert subprocess.run([tool, ssid], input=(password+"\n").encode(), stdout=subprocess.PIPE, stderr=subprocess.PIPE).returncode != 0
print("wpa_passphrase: PASS (PBKDF2, boundary and escaping tests)")
