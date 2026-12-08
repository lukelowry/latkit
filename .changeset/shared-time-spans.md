---
'latkit': patch
---

Views drawing the same time tiles share their pages.

- Changed: a span of a manifest's time tiles is decoded once, by a job off the frame, and every view draws it from the same pages, which the GPU holds once. Each view decoded and uploaded its own copy before.
- Changed: a span of a manifest that fails to decode reports the failure and is fetched again after its retry. It drew nothing without a word before.
