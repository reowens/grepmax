# grepmax identity

This directory supplies the public identity for documentation, websites and motion graphics.
The CLI and daemon have no runtime dependency on it.

- `identity.json` holds the public name, copy, repository and install command. Its
  `schemaVersion` covers this entire set. Increment it for incompatible changes.
- `tokens.json` defines the dark palette and terminal and code surfaces. The
  Atkinson family uses Hyperlegible Next for prose and Hyperlegible Mono for
  commands and display headings. Reserve yellow for the match or the action.
- `icon.svg` combines the G with a search lens. Keep its navy field and ample
  space around the handle. Use the symbol alone at favicon sizes.
- `wordmark.svg` is outlined lettering for light backgrounds. Use the name as
  live text when it needs to reflow or adapt to a dark background.
- `motion.json` times the chisel stroke in milliseconds. Reveal the matching
  expression from left to right. Use the final highlighted state for stills
  and reduced motion.

Consumers can pin these five files to a reviewed commit. Keep exports and
consumer-specific layout code in the consuming project. The public files
contain no scripts, remote resources or machine-local paths.
