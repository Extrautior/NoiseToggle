# NVIDIA Broadcast archive fixture

`broadcast-reference-clean.asar` is a synthetic ASAR with a package version, a small main script and an unrelated binary entry. The compiled C# assembly at NoiseToggle commit `f85298484a657b50b85218890cf20b87fab2d153` generated `broadcast-reference-patched.asar` through its `CreatePatchedArchive` method with the pinned bridge payload and expected version `2.2.0.10298`. The differential test compares the complete output bytes, including the header, packed entry order, offsets, manifest, SHA-256 integrity fields and contents.

This fixture does not open or modify an installed NVIDIA Broadcast archive or run the embedded JavaScript.
