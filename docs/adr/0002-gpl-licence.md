---
status: accepted (built); the reason no longer applies since ADR 0010
---

# GPL-3.0-or-later licence

nih-plug itself is ISC-licensed, but the VST3 bindings behind `nih_export_vst3!()` are GPLv3, so any VST3 build has to be GPL-compatible. We licensed the whole project GPL-3.0-or-later rather than drop VST3, which Ableton Live needs because it doesn't load CLAP.

## Consequences

- Every new dependency needs a GPL-compatible licence.
- Selling a closed-source build would mean writing new VST3 bindings or leaving nih-plug.

Since [ADR 0010](0010-nice-plug-instead-of-nih-plug.md) the plugin uses nice-plug, whose VST3 bindings are MIT/Apache-2.0. The GPL is now a choice rather than a requirement, and the project keeps it.
