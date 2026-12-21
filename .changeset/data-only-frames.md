---
'latkit': patch
---

Frames that change only data do less work on tables too large to draw whole.

- Rows appended to a vertex table no longer make its edges find their endpoints again.
- A hovered row lights its edges from the rows last found while the edges and what the view holds of them stay the same.
- A view chooses the camera's tiles again only when the camera, the row budget, or the table's order changes.
