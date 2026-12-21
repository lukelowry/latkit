---
'latkit': minor
---

Data reaches the GPU and the workers with fewer copies, and a frame does less work per row.

- Added: `Gpu::held` and `gpu.held`, the bytes latkit holds on the GPU: every buffer and texture it made and has not destroyed.
- Added: `Job::pieces`, a job's bytes in the pieces it holds them in. A host that runs jobs elsewhere writes each piece straight to where the job goes.
- Changed: a write of a whole column to a table with the same ids swaps the column's pages in and compares the old and new values a block of rows at a time.
- Changed: a page of rows is packed for the GPU as it uploads, within the frame's upload budget. A camera move that needs many new pages no longer packs them all in one frame.
- Changed: a pyramid job reads each row's place, priority, and endpoints from the columns as the data stores them, and finds the rows' bounds itself. The frame that asks builds no array per row.
- Changed: `budget.bytes` counts against everything held on the GPU. The page pool evicts cached pages before it grows past what tables, screen records, scratch, and render targets leave of the budget.
- Changed: the buffers of pass parameters are reused across frames.
- Changed: the benchmark reports each phase's slowest frame, its action time per frame, and the GPU bytes held, and judges the first two.
