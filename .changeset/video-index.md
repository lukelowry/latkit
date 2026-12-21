---
'latkit': patch
---

Windows players show a video's length and seek in it.

- Added: an MP4 ends with a fragment of no samples at the time the video ends, and an `mfra` box that holds the time and place of every fragment. Windows takes the video's length from the last fragment in the index. Without one it showed no length and no timeline. A player that reads the index seeks without reading every fragment first.
