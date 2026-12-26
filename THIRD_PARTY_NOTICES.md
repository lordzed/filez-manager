# Third-party notices

FileZ Manager is an independent Rust rebuild of
[Strata Files](https://github.com/cristipufu/strata-files), the macOS file
manager by Cristian Pufu, and is distributed under the MIT License (see
`LICENSE`).

## Original Strata Files

The application's design, feature set, theme format and the bundled theme
colour definitions originate from the upstream Strata Files project:

- Copyright (c) 2026 Cristian Pufu
- License: MIT — <https://github.com/cristipufu/strata-files>
- Bundled theme files in `assets/themes/` (Amber, Blue, Catppuccin, Coral,
  Dracula, Graphite, Green, Ice, Midnight, Plum, Purple, Rose, Sage, Sand,
  Slate, Teal and Tokyo Night) are taken from that project. Palette names such
  as Catppuccin, Dracula and Tokyo Night refer to their respective community
  colour schemes.

Upstream MIT notice:

```text
MIT License

Copyright (c) 2026 Cristian Pufu

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Rust crates

This build links the following open-source Rust crates (direct dependencies):

| Crate | Used for | License |
|---|---|---|
| `eframe`, `egui`, `egui_glow`, `epaint`, `ecolor`, `emath` | Native window, GPU painting, widgets | MIT OR Apache-2.0 |
| `winit`, `glutin`, `glow` | Windowing (X11/Wayland) and OpenGL | Apache-2.0 / MIT |
| `image` | Decoding image previews and thumbnails | MIT OR Apache-2.0 |
| `pulldown-cmark` | Markdown preview rendering | MIT |
| `notify` | Filesystem change watching | CC0-1.0 |
| `walkdir` | Directory traversal for indexing and sizing | MIT OR Unlicense |
| `crossbeam-channel` | Background worker channels | MIT OR Apache-2.0 |
| `rayon` | Parallel search and scanning | MIT OR Apache-2.0 |
| `regex` | Regex search and batch rename | MIT OR Apache-2.0 |
| `serde`, `serde_json` | Preferences and data formats | MIT OR Apache-2.0 |
| `chrono` | Local dates and timestamps | MIT OR Apache-2.0 |
| `flate2` | Gzip index snapshot and `.tar.gz` archives | MIT OR Apache-2.0 |
| `zip`, `tar` | Archive browsing and extraction | MIT / MIT OR Apache-2.0 |
| `dirs` | XDG user directories | MIT OR Apache-2.0 |
| `open` | Opening files with the desktop's default application | MIT |
| `percent-encoding` | `.trashinfo` path encoding | MIT OR Apache-2.0 |
| `fs2` | Volume free-space queries | MIT OR Apache-2.0 |
| `thiserror` | Error types | MIT OR Apache-2.0 |
| `clap` | Command-line interface | MIT OR Apache-2.0 |

Transitive dependencies and their exact versions are pinned in `Cargo.lock`;
their licence texts are available from their respective crates and
repositories. The MIT and Apache-2.0 licence texts may be obtained at
<https://opensource.org/license/mit> and
<https://www.apache.org/licenses/LICENSE-2.0>.

Fonts rendered by `egui` are the default fonts bundled with the `epaint`
crate (Ubuntu-Light, NotoEmoji and emoji-icon-font), under their respective
open font licences.
