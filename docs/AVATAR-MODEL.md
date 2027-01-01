# Default sample avatar: Polydancer

Run `./scripts/fetch-avatar.sh` with Bash, curl and GNU coreutils. It installs **Polydancer 1.0** by PolygonalMind at `assets/avatars/default.vrm` (ignored by Git). A verified copy is reused offline. A different file at this path will be replaced only after the download passes SHA-256 verification, so keep custom avatars elsewhere.

- [Pinned VRM on Arweave](https://arweave.net/jPOg-G0MPH55ZQmamFhT9f8cHn-hjeAQ0mRO5gWeKMQ) (1,242,088 bytes)
- SHA-256: `9bc28f2f2ab9d20aaa0da6c7b272a3f2363058414362bbfc176713c4585e4244`

## Model license

The downloaded GLB's JSON chunk declares `extensions.VRM.meta.licenseName = "CC0"`, `title = "Polydancer"`, `author = "PolygonalMind"`, `allowedUserName = "Everyone"` and `commercialUssageName = "Allow"`. [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) permits reuse, modification and redistribution, including commercial use, without required attribution. It does not grant trademark or publicity rights.

The [avatar record](https://github.com/ToxSam/open-source-avatars/blob/e493d4b559d6ccf61b09430ce4471a56f0348163/data/avatars/100avatars-r1.json) identifies this exact URL as avatar 021, project `100avatars-r1`. The [collection record](https://github.com/ToxSam/open-source-avatars/blob/e493d4b559d6ccf61b09430ce4471a56f0348163/data/projects.json) also lists CC0. The license evidence comes from the asset and its collection, not the registry code.

The pixiv three-vrm example was excluded: [VRM1_Constraint_Twist_Sample](https://github.com/vrm-c/vrm-specification/tree/bc5963677d82c2b809629190c08e9e3f29abb4ba/samples/VRM1_Constraint_Twist_Sample) uses the VRM Public License 1.0, not CC0 or MIT.

## Rig and limitations

This is **VRM 0.x** (`specVersion: "0.0"`), not VRM 1.0. Inspection found one skin, 52 humanoid bone mappings and non-binary blend shapes bound for A, E, I, O, U and Blink. LookLeft and Blink_L have empty bindings. Do not rely on independent eyelids, gaze or emotion presets. These checks cover the model data, not runtime rendering or animation.
