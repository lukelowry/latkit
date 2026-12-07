---
'latkit': minor
---

Every gesture moves the camera about the ground under the pointer, a camera's center is a point on the ground, and the zoom and pan limits slow gestures and bind nothing else.

Added

- A finger left down after a pinch pans on, and a released pinch coasts as a released drag does.
- The wheel with Control held, which is how a browser sends a trackpad pinch, zooms as far as the fingers spread.

Changed

- A pan, a turn, a tilt, and a zoom all hold the ground under the pointer, found from the pointer's ray. They pivoted on whatever the frame drew there, so a zoom over a raised row or a tilted map lifted the camera's center off the ground, where zooming in stalled and then showed nothing.
- A camera's `center` is `[x, y]`, a point on the ground, and a zoom level draws the ground there the same size whatever moved the camera. A fit of raised rows looks at the ground that shows them in the middle of the view.
- A drag pans or turns as soon as it moves, without waiting to learn what lies under the press, unless a row there could take the drag.
- A gesture slows into a zoom or pan limit and never passes it. It stopped at once.
- The limits bind only gestures. `view.camera`, `view.fly`, and fits go where they are told, and a resize or new insets leave the camera where it is. A frame moved the camera back within its limits and reported a `camera` event.
- On a flat map the camera's center stays on the world, so the world's edge can reach the middle of the view, with the background past it. Gestures zoom out until the world spans a third of the view's shorter side, as the globe does. The view's edges stopped at the world's.
- Nothing lies too far from the camera to draw. Rows more than 100 times as far as the camera's center were cut off.

Removed

- A camera center's elevation. `center: [x, y, elevation]` is an error.
