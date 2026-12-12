---
'latkit': minor
---

Views reuse static rows and keep completed spatial indexes across device recovery. Queries skip unrelated IDs and sort only the requested page. Large XY traces draw fewer segments during interaction.

Use `interactivePixelRatio` to limit canvas resolution during camera movement and `Video.prepare()` to start codec setup before recording. Windows MP4 export avoids a frame copy.
