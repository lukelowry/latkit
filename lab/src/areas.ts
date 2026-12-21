/**
 * The areas the Telemetry page's signals lie in, and their table: a column of points its map draws.
 * The recorded day holds the same table.
 */
export const AREAS = ['North', 'South', 'East', 'West', 'Coast', 'Valley'];
export const AREA_TABLE = {
  name: AREAS,
  area: AREAS.map((_, i) => i),
  x: AREAS.map(() => 0),
  y: AREAS.map((_, i) => -i),
};
