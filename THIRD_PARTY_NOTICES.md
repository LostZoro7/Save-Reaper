# Third-party notices

Save Reaper is built with open source libraries. Their licenses apply to them.

## Slint (user interface)

Save Reaper uses [Slint](https://slint.dev) under the GNU GPLv3.

## Ludusavi Manifest (game save locations)

The game list used by **Scan this PC** is the
[Ludusavi manifest](https://github.com/mtkennerly/ludusavi-manifest) by Matthew T. Kennerly
(tooling licensed under MIT). Save Reaper does not include or redistribute it; each copy
downloads it from that repository the first time you scan.

The manifest is compiled from [PCGamingWiki](https://www.pcgamingwiki.com), whose content is
licensed [CC BY-NC-SA 3.0](https://creativecommons.org/licenses/by-nc-sa/3.0/). Thank you to
the PCGamingWiki contributors. To fix a missing or wrong save path, edit the wiki.

## Rust crates

Other dependencies (serde, zip, walkdir, blake3, chrono, rfd, glob, dirs, ureq, tray-icon,
image and more) are mostly MIT or Apache-2.0. To generate the full list with license texts:

    cargo install cargo-about
    cargo about init
    cargo about generate about.hbs > licenses.html
