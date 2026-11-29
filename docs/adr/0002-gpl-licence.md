---
status: accepted (built)
---

# GPL-3.0-or-later licence

nih-plug itself is ISC-licensed, but the VST3 bindings behind `nih_export_vst3!()` are GPLv3, so any VST3 build has to be GPL-compatible. We licensed the whole project GPL-3.0-or-later rather than drop VST3, which Ableton Live needs because it doesn't load CLAP.

## Consequences

- Every new dependency needs a GPL-compatible licence.
- Selling a closed-source build would mean writing new VST3 bindings or leaving nih-plug.
