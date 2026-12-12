---
'latkit': patch
---

Video export bounds queued frames during long holds and writes MP4 fragments with fewer copies. The CLI loads external patch data a few frames ahead during span playback. In the browser, aborting during a pending write rejects the frame.
