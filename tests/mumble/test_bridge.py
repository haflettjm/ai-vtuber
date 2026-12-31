import array
import asyncio
import importlib.util
import contextlib
import io
import os
import pathlib
import tempfile
import unittest
from unittest.mock import patch

PATH = pathlib.Path(__file__).resolve().parents[2] / 'scripts/mumble/nova_mumble.py'
spec = importlib.util.spec_from_file_location('nova_mumble', PATH)
bridge = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bridge)


def pcm(value, count=bridge.FRAME):
    return array.array('h', [value] * count).tobytes()


class BridgeTests(unittest.TestCase):
    def test_mixes_overlapping_speakers_and_bounds_queue(self):
        mixer = bridge.Mixer()
        mixer.push(1, pcm(20000))
        mixer.push(2, pcm(20000))
        self.assertEqual(array.array('h', mixer.frame())[0], 32767)
        self.assertEqual(mixer.frame(), pcm(0))
        mixer.push(1, pcm(5, bridge.FRAME * 20))
        self.assertEqual(len(mixer.pending[1]), bridge.FRAME_BYTES * 10)

    def test_silence_gate_preserves_preroll_and_stops(self):
        gate = bridge.AudioGate(hangover=2)
        self.assertEqual(gate.feed(pcm(0)), b'')
        self.assertEqual(gate.feed(pcm(40)), pcm(0) + pcm(40))
        self.assertEqual(gate.feed(pcm(0)), pcm(0))
        self.assertEqual(gate.feed(pcm(0)), pcm(0))
        self.assertEqual(gate.feed(pcm(0)), b'')

    def test_output_mute_clears_queue_and_preroll_without_affecting_receive(self):
        class Buffer:
            def __init__(self): self.data = bytearray()
            @property
            def buffered(self): return len(self.data) / (48000 * 2)
            def write(self, data, timeout): self.data.extend(data)
            def clear(self): self.data.clear()
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / 'mutes.json'
            buf = Buffer()
            out = bridge.OutgoingAudio(buf, path)
            out.feed(pcm(0))  # held in pre-roll
            out.feed(pcm(70))
            self.assertTrue(buf.data)
            path.write_text('{"mumble_output":true,"discord_output":false}')
            out.refresh()
            self.assertTrue(out.muted)
            self.assertFalse(buf.data)
            out.feed(pcm(90))
            self.assertFalse(buf.data)
            # The incoming mixer is a separate path and continues to deliver audio.
            mixer = bridge.Mixer()
            mixer.push(1, pcm(100))
            self.assertEqual(mixer.frame(), pcm(100))
            path.write_text('{"mumble_output":false,"discord_output":true}')
            out.refresh()
            out.feed(pcm(80))
            self.assertEqual(bytes(buf.data), pcm(80))  # no stale pre-roll

    def test_output_mute_fails_closed_for_invalid_or_unreadable_settings(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / 'mutes.json'
            self.assertFalse(bridge.output_muted(path))
            for contents in ('{', '[]', '{"mumble_output":"false"}', '{"unknown":false}'):
                path.write_text(contents)
                self.assertTrue(bridge.output_muted(path), contents)
            path.unlink()
            path.mkdir()  # reading a directory fails regardless of the user's privileges
            self.assertTrue(bridge.output_muted(path))

    def test_mute_watcher_reloads_without_new_audio(self):
        class Buffer:
            buffered = 0
            def __init__(self): self.clears = 0
            def clear(self): self.clears += 1
        async def check(path):
            buf = Buffer()
            out = bridge.OutgoingAudio(buf, path)
            task = asyncio.create_task(out.watch())
            try:
                path.write_text('{"mumble_output":true}')
                await asyncio.sleep(.08)
                self.assertTrue(out.muted)
                self.assertGreater(buf.clears, 0)
                path.write_text('{"mumble_output":false}')
                await asyncio.sleep(.08)
                self.assertFalse(out.muted)
            finally:
                task.cancel()
                with contextlib.suppress(asyncio.CancelledError):
                    await task
        with tempfile.TemporaryDirectory() as tmp:
            asyncio.run(check(pathlib.Path(tmp) / 'mutes.json'))

    def test_failed_route_creation_removes_only_owned_modules(self):
        routes = bridge.PipeWireRoutes()
        with patch.object(routes, 'load', side_effect=lambda *a: routes.modules.append('7') if not routes.modules else (_ for _ in ()).throw(RuntimeError('failure'))), \
             patch('subprocess.run') as run:
            with self.assertRaises(RuntimeError):
                routes.open()
            self.assertEqual(run.call_args.args[0], ['pactl', 'unload-module', '7'])
            self.assertEqual(routes.modules, [])

    def test_tls_defaults_to_verification(self):
        args = bridge.args_parser().parse_args(['example.org'])
        self.assertTrue(bridge.ssl_for(args).check_hostname)
        self.assertNotEqual(bridge.ssl_for(args).verify_mode, 0)

    def test_channel_path_requires_each_component(self):
        class Channel:
            def __init__(self, channel_id):
                self.channel_id = channel_id
        class State:
            def find_channel(self, name, *, parent):
                return {(0, 'Gaming'): Channel(4), (4, 'General'): Channel(7)}.get((parent, name))
        self.assertEqual(bridge.channel_id(State(), 'Gaming/General'), 7)
        with self.assertRaises(ValueError):
            bridge.channel_id(State(), 'Gaming/Missing')

    def test_move_out_of_requested_channel_stops_bridge(self):
        class User:
            channel_id = 8
        class State:
            myself = User()
        class Client:
            connected = True
            state = State()
        with self.assertRaisesRegex(RuntimeError, 'requested channel'):
            asyncio.run(bridge.watch_channel(Client(), 7))

    def test_password_is_removed_from_child_environment_and_redacted(self):
        async def fail(_args, password):
            self.assertEqual(password, 'secret-value')
            self.assertNotIn('MUMBLE_PASSWORD', os.environ)
            raise ValueError('server rejected secret-value')
        output = io.StringIO()
        with patch.dict(os.environ, {'MUMBLE_PASSWORD': 'secret-value'}), \
             patch.object(bridge, 'run', fail), \
             patch.object(bridge.sys, 'argv', ['nova_mumble.py', '--managed', 'example.org']), \
             contextlib.redirect_stdout(output):
            self.assertEqual(bridge.main(), 1)
        self.assertNotIn('secret-value', output.getvalue())
        self.assertIn('[redacted]', output.getvalue())


if __name__ == '__main__':
    unittest.main()
