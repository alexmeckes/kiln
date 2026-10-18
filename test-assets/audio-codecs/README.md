# Compressed audio fixtures

Original generated 440Hz sine, 48kHz stereo, 0.24seconds. No external recording.
Generated using local ffmpeg lavfi `sine=frequency=440:sample_rate=48000:duration=0.24`,
`-ac 2 -map_metadata -1`, then libmp3lame128k, AAC96k/ADTS and libopus64k/Ogg.
Retained bytes pin decoder tests; ffmpeg is not a runtime/import dependency.
