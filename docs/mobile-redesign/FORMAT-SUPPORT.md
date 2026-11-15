# Current desktop file support

Inventory of the native desktop fork's current handlers, inspected during the
mobile redesign planning. This is source-level coverage, not a claim that every
codec/container combination has been playback-tested on every operating system.

| Category | Recognized formats or handling |
| --- | --- |
| Code and plain text | UTF-8 files regardless of extension, subject to editor limits. Examples: TS/JS, Python, Rust, JSON, YAML, TOML, SQL, CSS, logs and configuration files. Syntax highlighting varies by language. |
| Markdown | .md, .mdx, .markdown; rendered Markdown and source views. MDX recognition does not imply executing React components. |
| Images | .png, .jpg/.jpeg, .gif, .webp, .avif, .bmp, .ico. AVIF decoding has a macOS-native path. |
| Vector images | .svg rendered preview and source. |
| PDF | .pdf document preview. |
| Tables | .csv, .tsv structured table view. |
| Notebooks | .ipynb notebook view; execution has separate kernel/runtime requirements. |
| HTML | .html, .htm preview. |
| Diagrams | .mmd, .mermaid; Mermaid diagrams also render in Markdown. |
| Audio | .mp3, .wav, .m4a, .aac, .ogg, .flac, with platform/codec-dependent playback. |
| Video containers | .mp4, .m4v, .mov, .webm, .ogv, .avi, .mkv, .mpg, .mpeg, .3gp, .3g2. Native playback is implemented on macOS; codec/container compatibility is not guaranteed by extension recognition. |

No dedicated Word, Excel or PowerPoint preview handler was found. CSV/TSV
support is not XLS/XLSX workbook support. TIFF is used internally for macOS AVIF
conversion, but that does not establish a direct TIFF-file preview handler.

The general local editor limits text to 2 MiB and 16 KiB per line. The generic
local preview reader limits non-video reads to 32 MiB. Structured viewers and
remote-file reads have their own paths and limits; these numbers must not be
treated as universal audio/video limits.

The mobile source now includes text/code, rendered Markdown, images, SVG,
CSV/TSV, notebooks, standalone Mermaid, audio, native PDF, video and sandboxed
HTML readers. PDF uses react-native-pdf; video uses expo-video; HTML uses
react-native-webview with JavaScript, frames, forms and external/file resources
disabled. Native dependencies require a rebuilt development client.

Mobile transfers are capped at 32 MiB, with a 6 MiB text-preview cap. Media
playback depends on device codecs and reports unsupported content explicitly.
Notebook execution, Mermaid inside Markdown fences, HTML relative assets and
streaming large video remain outside the first release. Platform runtime checks
are tracked in [STATUS.md](STATUS.md); source coverage alone does not establish
that a reader has passed device validation.

## Sources

- [Generic text/image reads and video extension list](../../crates/monocode-core/src/files/document.rs)
- [Structured/audio/PDF handler mapping](../../crates/monocode-gpui/src/file_editor/studio.rs)
- [Markdown and SVG editor previews](../../crates/monocode-gpui/src/file_editor.rs)
- [Image conversion and media view](../../crates/monocode-gpui/src/file_editor/media.rs)
- [macOS video host](../../crates/monocode-gpui/src/file_editor/video.rs)
- [Existing mobile reader](../../mobile/src/features/files/FileScreen.tsx)
