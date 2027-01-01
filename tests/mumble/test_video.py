"""Nova's video sender. The packets below come from the mumble-video client's own code."""
import pathlib
import sys
import types
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).parents[2] / 'scripts/mumble'))
import nova_video as video

KEY = bytes(i * 7 + 1 for i in range(16))
# sequence number, length, all zero bytes, datagram
REFERENCE = [
    (1, 1, False, '0100000001dfff1ace'),
    (2, 1, True, '0100000002483f14b7'),
    (5, 16, False, '01000000053ee093d9fd154abcb448310b0a2f3b6752edf2'),
    (6, 16, True, '010000000611240caf513165b2a484d49411b12542641232'),
    (7, 17, False, '0100000007016e8ee5f0aa8061e5aacf22083de9007b37a388'),
    (8, 17, True, '010000000840ca21b9f33c3b64d591a5939a148ad5fdc9c3ec'),
    (11, 32, False, '010000000b2bd05de15c5c7bf043224450643e3b4da32ac3bfff059696be393c8db5677b530734df'),
    (12, 32, True, '010000000c6e89262dafaab2454dd68c3a05ae557a086f65f0e5715e71edb0bd0fbbff8e20a26675'),
    (13, 33, False, '010000000dab2a690e4c3e8759c62c80956ed484dc148a449a4f4da10671f3055c5dc7f150ee35cd4a'),
    (14, 33, True, '010000000ec4301cea509a23da6886e1009f2bd6eef4ca0d7bc81fd11fc77e1add444ada21469dae34'),
]


def body(size, zero):
    return bytes(size) if zero else bytes((i * 13 + size) & 255 for i in range(size))


class Crypt(unittest.TestCase):
    def test_packets_match_the_client(self):
        for sequence, size, zero, expected in REFERENCE:
            crypt = video.VideoCrypt(KEY)
            crypt.sequence = sequence - 1
            self.assertEqual(crypt.encrypt(body(size, zero)).hex(), expected, (size, zero))

    def test_other_end_reads_once_and_refuses_changes(self):
        ours, server = video.VideoCrypt(KEY), video.VideoCrypt(KEY, server=True)
        packet = ours.encrypt(body(500, False))
        broken = packet[:-1] + bytes([packet[-1] ^ 1])
        self.assertRaises(ValueError, server.decrypt, broken)
        self.assertEqual(server.decrypt(packet), body(500, False))
        self.assertRaises(ValueError, server.decrypt, packet)


class Wire(unittest.TestCase):
    def test_largest_packet_fits_a_datagram(self):
        top = 2 ** 32 - 1
        packets = video.fragments(top, 2 ** 64 - 1, bytes(300000 - 30000), True, top, top, 2 ** 64 - 1)
        self.assertEqual(len(packets), 246)
        # Room for the server to add the sender.
        self.assertLessEqual(max(map(len, packets)) + 8 + 6, 1200)
        self.assertEqual(video.fragments(1, 1, bytes(300000), True, 1, 1, 1), [])

    def test_malformed_messages_are_refused(self):
        for bad in (b'\x08', b'\x12\x05ab', b'\x0b', b'\xff' * 12):
            self.assertRaises(ValueError, lambda: list(video.fields(bad)))


class Sender(unittest.TestCase):
    def camera(self):
        sent, news = [], []
        connection = types.SimpleNamespace(_dispatch=lambda *a: None, _outbound=bytearray(), data_to_send=lambda: b'')
        client = types.SimpleNamespace(_conn=connection, _writer=types.SimpleNamespace(write=lambda d: None),
                                       state=types.SimpleNamespace(session=7))
        camera = video.Camera(client, news.append)
        camera.transport = types.SimpleNamespace(sendto=sent.append, close=lambda: None)
        camera.crypt = video.VideoCrypt(KEY)
        camera.stream, camera.live = 1, (1280, 720, 30)
        return camera, sent, news

    def test_starts_on_a_keyframe_and_resends_only_what_was_lost(self):
        camera, sent, _ = self.camera()
        camera.send(b'x' * 10, False)
        self.assertEqual(sent, [])
        camera.send(b'x' * 5000, True)
        self.assertEqual(len(sent), 5)
        unit = video.field(1, 1) + video.varint(3 << 3 | 1) + (0b10010).to_bytes(8, 'little')
        camera.resend(video.field(2, 1) + video.field(3, unit))
        self.assertEqual(len(sent), 7)
        camera.resend(video.field(2, 9) + video.field(3, unit))
        self.assertEqual(len(sent), 7)

    def test_only_video_refusals_stop_the_camera(self):
        camera, _, news = self.camera()
        camera.control(video.PERMISSION_DENIED, video.field(1, 0x8))
        self.assertTrue(camera.live)
        camera.control(video.PERMISSION_DENIED, video.field(1, video.SHARE_VIDEO))
        self.assertFalse(camera.live)
        self.assertEqual(news[-1]['video'], 'refused')

    def test_knows_who_else_shares_video(self):
        camera, _, _ = self.camera()
        state = lambda user, stream, on: camera.control(video.VIDEO_STATE, video.field(1, user) + video.field(2, stream) + (video.field(3, 1) if on else b''))
        state(9, 1, True); state(9, 2, True); state(9, 1, False)
        self.assertTrue(camera.shares(9))
        self.assertFalse(camera.shares(8))
        state(9, 2, False); state(8, 1, False)
        camera.control(video.VIDEO_STATE, video.field(1, b'x') + video.field(3, 1))
        self.assertEqual(camera.others, {})

    def test_knows_which_servers_carry_video(self):
        for version, release, config, expected in (
                (0x010500, b'1.5.0', video.field(4, 5000), False),
                (0x010700, b'1.7.0', video.field(4, 5000), True),
                (0x010A00, b'1.10.0', video.field(8, 1), True)):
            camera, _, _ = self.camera()
            camera.control(video.VERSION, video.field(1, version) + video.field(2, release))
            camera.control(video.SERVER_CONFIG, config)
            self.assertEqual(camera.supported, expected, release)


if __name__ == '__main__':
    unittest.main()
