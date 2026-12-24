"""Regenerate the reference data in this directory from the original seestarpy.

    PYTHONPATH=/path/to/seestarpy/src python generate.py

Needs seestarpy's dependencies plus numpy. Never contacts a telescope.
"""
import base64, json, pathlib, sys

import seestarpy
from seestarpy import auth, connection, plan, raw, stack, stream, ui
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa
import numpy as np

HERE = pathlib.Path(__file__).parent
connection.VERBOSE_LEVEL = 0

REPLIES = {
    "get_device_state": {"device": {"firmware_ver_int": 2900, "focal_len": 260.0,
                                    "product_model": "Seestar S50 Pro", "sn": "abc"},
                         "mount": {"equ_mode": True}},
    "get_setting": {"stack_dither": {"pix": 50, "interval": 5, "enable": False}},
}
sent = []


def fake_send(self, params, quiet=False):
    sent.append(json.loads(json.dumps(params)))
    return {"code": 0, "method": params["method"], "result": REPLIES.get(params["method"], 0)}


connection._Connection.send = fake_send

CASES = {
    "device_state": lambda: raw.get_device_state(["mount"]),
    "page_number": lambda: raw.get_img_file_page_number("MyWorks/M 31"),
    "page_name": lambda: raw.get_img_file_page_name(2),
    "start_view_target": lambda: raw.iscope_start_view(13.4, 54.9, "Mizar", True),
    "start_view_camera": lambda: raw.iscope_start_view(),
    "start_view_mosaic": lambda: raw.iscope_start_view(13.4, 54.9, "Mizar", mosaic={"scale": 3.5}),
    "stop_view": lambda: raw.iscope_stop_view(),
    "stop_stage": lambda: raw.iscope_stop_view("Stack"),
    "start_stack": lambda: raw.iscope_start_stack(True),
    "move_focuser": lambda: raw.move_focuser(1605),
    "play_sound": lambda: raw.play_sound(80),
    "gain": lambda: raw.set_control_value(90),
    "sequence_name": lambda: raw.set_sequence_setting("M 31"),
    "location": lambda: raw.set_user_location(48.2, 16.4),
    "goto": lambda: raw.scope_goto(13.4, 54.8),
    "sync": lambda: raw.scope_sync(13.4, 54.8),
    "track": lambda: raw.scope_set_track_state(True),
    "speed_move": lambda: raw.scope_speed_move(180, 1500, 10),
    "polar_align": lambda: raw.start_polar_align(True, 3),
    "polar_align_again": lambda: raw.start_polar_align(False, 3),
    "delete_image": lambda: raw.delete_image("a.fit"),
    "park": lambda: ui.close(),
    "exposure": lambda: raw.set_setting(exp_ms={"stack_l": 20000}),
    "filter": lambda: ui.filter_wheel("lp"),
    # Not ui.dew_heater: a real S50 Pro refuses the setting it sends first.
    "dew_on": lambda: raw.pi_output_set2(True, 90),
    "dew_off": lambda: raw.pi_output_set2(False, 0),
    "dither": lambda: raw.set_setting(stack_dither={"pix": 60, "interval": 4, "enable": True}),
    "jpeg_mode": lambda: raw.set_image_transfer_mode("Jpg"),
    "batch": lambda: stack.set_batch_stack_setting("MyWorks/M 31_sub", ["a.fit", "x/b.fit"]),
    "stop_plan": lambda: plan.stop_view_plan(),
    "clear_plan": lambda: plan.clear_view_plan(),
    "clear_batch": lambda: stack.clear_batch_stack(),
}
for name in """get_albums get_camera_info get_camera_state get_disk_volume
        get_focuser_position get_last_solve_result get_solve_result get_stack_info
        get_sensor_calibration get_setting get_user_location get_view_state get_wheel_position
        get_wheel_setting get_sequence_setting iscope_get_app_state pi_get_time pi_is_verified
        pi_reboot scope_get_equ_coord scope_get_horiz_coord scope_get_track_state
        scope_move_to_horizon start_auto_focuse stop_auto_focuse start_create_dark
        stop_create_dark stop_polar_align start_scan_planet start_solve stop_solve
        test_connection get_dark_files""".split():
    CASES[name] = getattr(raw, name)
CASES["pi_shutdown"] = lambda: raw.pi_shutdown(force=True)
for name in ("get_batch_stack_setting", "start_batch_stack", "stop_batch_stack"):
    CASES[name] = getattr(stack, name)

commands = {}
for name, fn in CASES.items():
    sent.clear()
    stack.firmware_version.__globals__["_firmware_cache"].clear()
    fn()
    commands[name] = list(sent)

# --- plans -------------------------------------------------------------------


def panels(p):
    return [[t["target_name"], *t["target_ra_dec"], t["start_min"], t["duration_min"]]
            for t in p["list"]]


CORNERS = [(5.3, -7.0), (5.9, -7.5), (5.8, -3.0), (5.5, -1.5)]
WRAP = [(23.8, 58.0), (0.3, 57.0), (0.4, 63.0), (23.9, 64.0)]
plans = {
    "rectangle": panels(plan.create_mosaic_plan("p", 0.05, 41.0, 3.0, 5.0, 1.1, 2.0, 200, 1300,
                                                False, "T")),
    "polygon": panels(plan.create_polygon_plan("p", CORNERS, 1.1, 2.0, 200, 60, True, "T")),
    "polygon_wrap": panels(plan.create_polygon_plan("p", WRAP, 1.1, 2.0, 200, 60, True, "T")),
    "corners": CORNERS, "corners_wrap": WRAP,
}

# --- authentication ----------------------------------------------------------

key_path = HERE / "test_key.pem"
if not key_path.exists():          # a throwaway key, not ZWO's
    key_path.write_bytes(rsa.generate_private_key(65537, 2048).private_bytes(
        serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption()))
challenge = "c2Vlc3Rhci10ZXN0LWNoYWxsZW5nZQ=="
secret = bytes(range(48))
session = auth.SecureSession(secret)
crypto = {
    "challenge": challenge,
    "signature": auth.sign_challenge(str(key_path), challenge),
    "secret": base64.b64encode(secret).decode(),
    "plain": ['{"id":1}', '{"id":2,"x":"\u00e9"}'],
}
crypto["sealed"] = [session.wrap(t) for t in crypto["plain"]]
public = serialization.load_pem_private_key(key_path.read_bytes(), None).public_key()
crypto["envelope"] = {
    "version": 1, "wrap": "RSA-OAEP-SHA256", "kdf": "HKDF-SHA256", "cipher": "AES-128-GCM",
    "msg_fmt": "rpc1",
    "data": base64.b64encode(public.encrypt(secret, padding.OAEP(
        padding.MGF1(hashes.SHA256()), hashes.SHA256(),
        b"seestar-rpc-envelope-v1:" + challenge.encode()))).decode(),
}

# What the telescope side would send back: the handshake's last reply, an event,
# then the reply to the first command.
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
okm = HKDF(hashes.SHA256(), 20, secret[:16], b"seestar-rpc-v1/json/s2c").derive(secret[16:])


def device_seal(n, text):
    seq = n.to_bytes(8, "big")
    header = secret[:16] + seq + okm[16:] + seq
    aad = b"seestar-field-v1\x01" + header + b"\x00\x04json" + bytes(6)
    return "rpc1:" + base64.b64encode(
        header + AESGCM(okm[:16]).encrypt(header[24:], text.encode(), aad)).decode()


crypto["device"] = [device_seal(i + 1, t) for i, t in enumerate([
    '{"id":1003,"code":0}', '{"Event":"PiStatus"}', '{"id":10000,"code":0,"result":"hi"}'])]

# --- image stretch -----------------------------------------------------------

rng = np.random.default_rng(1)
rgb = np.clip(rng.normal(1200, 60, (40, 50, 3)), 0, 65535)
rgb[10:13, 20:23] += 30000
rgb = rgb.astype(np.uint16)
stretch = {"width": 50, "height": 40,
           "rgb16": base64.b64encode(rgb.tobytes()).decode(),
           "rgb8": base64.b64encode(stream.auto_stretch(rgb).tobytes()).decode()}

(HERE / "reference.json").write_text(json.dumps(
    {"commands": commands, "replies": REPLIES, "plans": plans, "crypto": crypto,
     "stretch": stretch}, indent=1) + "\n")
print(len(commands), "commands;", {k: len(v) for k, v in plans.items()})
