# Bundled UI font

Roboto normal and italic variable TrueType fonts, from Google's official font
repository: https://github.com/google/fonts/tree/main/ofl/roboto . Downloaded
2026-10-09. The original files are renamed locally without modifying font data.

- `Roboto.ttf`: `d7598e12c5dbef095ff8272cfc55da0250bd07fbdecbac8a530b9b277872a134`
- `Roboto-Italic.ttf`: `9725a847af6b460ffca162ae66d20dad48b01876137947180b42d7dcd7887182`

Copyright and permission terms are in `OFL.txt`, embedded with the font bytes in
native/Wasm applications and exposed through `ui_font_license`. Runtime font
family names bind both files' SHA-256 to avoid substituting cached fonts.
