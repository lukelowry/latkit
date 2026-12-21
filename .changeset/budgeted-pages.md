---
'latkit': patch
---

A frame that brings many pages makes only what its upload budget covers.

- Changed: text is coded as its pages upload, within the frame's upload budget. It was coded when a page was asked for, so a camera move coded every new page in one frame. A text the scene names takes its code when the scene is read, and a row that holds it draws as that text whenever its page arrives.
- Changed: a page made as it uploads counts against `uploadPerFrame` by about the time making it takes: 14 times its bytes for values gathered in a paged table's draw order, and 90 times for text. Gathered values counted 4 times, and text was not counted.
- Changed: areas are shaped by one job for each page of rows, so several workers shape a table at once, and a frame takes in at most 8 MiB of finished shapes, or one job's. One job shaped every page, and a frame read, packed, and uploaded its whole answer.
- Changed: a paged table draws every row when the camera moves on before its pages arrive. A page still uploading was dropped when newer tables replaced the ones waiting for it, and the drawing then swapped in without its tables, so rows stayed undrawn or drew as missing values. It showed only when uploads took several frames.
