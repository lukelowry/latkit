/**
 * Builders for the expressions that scene options take. A scene is plain data, typed in
 * `inputs.ts`. Nothing here needs WebAssembly.
 */

import type { TableInput } from './data.js';
import type {
  Colormap,
  ColormapNode,
  ExprNode,
  FieldNode,
  Marker,
  ScaleNode,
  State,
  Units,
} from './inputs.js';

/**
 * A CSS color, such as `'#ffb000'` or `'rebeccapurple'`. In an expression, a string that does not
 * start with `$` is a color.
 */
export type Color = string;

/**
 * An option's value: an {@link Expr} or its JSON form. In JSON, `null` is a missing value, a string
 * starting with `$` reads a field (`'$kv'` reads field `kv`), and any other string is a CSS color.
 * Color options take a value that computes a color.
 */
export type ExprInput = Expr | ExprNode;

const nodeOf = (input: ExprInput): ExprNode => (input instanceof Expr ? input.node : input);

/**
 * A value for every row of a mark: a constant, a color, a field, view state, or arithmetic on them.
 * Color options take one that computes a color: a CSS color, a value mapped through a colormap, or
 * a conditional that chooses between colors.
 */
export class Expr {
  /** The expression's JSON form. */
  readonly node: ExprNode;

  /** Wraps an expression's JSON form. The builders cover common cases. */
  constructor(node: ExprNode) {
    this.node = node;
  }

  /** Returns the JSON form. `JSON.stringify` calls it. */
  toJSON(): ExprNode {
    return this.node;
  }

  /**
   * Reads this expression's fields from `table`, such as `weather.table('Station')`, joined by row
   * id. The view also loads that table's dataset. With {@link Expr.of}, each row reads the row of
   * `table` that has the id its reference names, so an edge reads a recording of its buses as
   * `field('va').from(run.table('Bus')).of('from')`.
   */
  from(table: TableInput): Expr {
    return new Expr(mapFields(this.node, (f) => ({ ...f, from: table })));
  }

  /**
   * Reads this expression's fields from the row that reference field `reference` of the mark's table
   * names, such as `field('kv').of('from')` for an edge's first bus. Writing that row's fields
   * changes every row that names it. A row whose reference names no row reads missing values.
   *
   * A table too large to draw at once is paged by its rows' own position fields. A position that
   * adds a field read through a reference moves its rows without paging the table again.
   */
  of(reference: string): Expr {
    return new Expr(mapFields(this.node, (f) => ({ ...f, of: reference })));
  }

  /**
   * Reads this expression's sampled fields at the last frame at or before the view's `at`, without
   * interpolating toward the next frame.
   */
  step(): Expr {
    return new Expr(mapFields(this.node, (f) => ({ ...f, step: true })));
  }

  /**
   * Reads this expression's sampled fields `by` axis units behind the view's `at`, interpolated as
   * they are there, and missing before a field's first frame. Lags add. A rate over half a second
   * is `field('w').sub(field('w').lag(0.5)).div(0.5)`.
   */
  lag(by: number): Expr {
    return new Expr(mapFields(this.node, (f) => ({ ...f, lag: (f.lag ?? 0) + by })));
  }

  /** The sum of this value and `other`. */
  add(other: ExprInput): Expr {
    return new Expr({ add: [this.node, nodeOf(other)] });
  }
  /** This value minus `other`. */
  sub(other: ExprInput): Expr {
    return new Expr({ sub: [this.node, nodeOf(other)] });
  }
  /** The product of this value and `other`. */
  mul(other: ExprInput): Expr {
    return new Expr({ mul: [this.node, nodeOf(other)] });
  }
  /** This value divided by `other`. Dividing by 0 gives a missing value. */
  div(other: ExprInput): Expr {
    return new Expr({ div: [this.node, nodeOf(other)] });
  }
  /** The remainder of this value divided by `other`, with the sign of `other`: `-1 rem 3` is 2. */
  rem(other: ExprInput): Expr {
    return new Expr({ rem: [this.node, nodeOf(other)] });
  }
  /** This value raised to the power `other`. */
  pow(other: ExprInput): Expr {
    return new Expr({ pow: [this.node, nodeOf(other)] });
  }
  /** Multiplies this color's sRGB channels by the factor, clamping them and preserving alpha. */
  brightness(factor: ExprInput): Expr {
    return new Expr({ brightness: [this.node, nodeOf(factor)] });
  }

  /** The smaller of this value and `other`. */
  min(other: ExprInput): Expr {
    return new Expr({ min: [this.node, nodeOf(other)] });
  }
  /** The larger of this value and `other`. */
  max(other: ExprInput): Expr {
    return new Expr({ max: [this.node, nodeOf(other)] });
  }
  /** This value limited to the range from `low` to `high`. */
  clamp(low: ExprInput, high: ExprInput): Expr {
    return this.max(low).min(high);
  }
  /** 1 where this value is less than `other`, else 0. */
  lt(other: ExprInput): Expr {
    return new Expr({ lt: [this.node, nodeOf(other)] });
  }
  /** 1 where this value is at most `other`, else 0. */
  le(other: ExprInput): Expr {
    return new Expr({ le: [this.node, nodeOf(other)] });
  }
  /** 1 where this value is greater than `other`, else 0. */
  gt(other: ExprInput): Expr {
    return new Expr({ gt: [this.node, nodeOf(other)] });
  }
  /** 1 where this value is at least `other`, else 0. */
  ge(other: ExprInput): Expr {
    return new Expr({ ge: [this.node, nodeOf(other)] });
  }
  /** 1 where this value equals `other`, else 0. Colors compare too. */
  eq(other: ExprInput): Expr {
    return new Expr({ eq: [this.node, nodeOf(other)] });
  }
  /** 1 where this value differs from `other`, else 0. Colors compare too. */
  ne(other: ExprInput): Expr {
    return new Expr({ ne: [this.node, nodeOf(other)] });
  }
  /** 1 where this value and `other` are both above 0.5, else 0. */
  and(other: ExprInput): Expr {
    return new Expr({ and: [this.node, nodeOf(other)] });
  }
  /** 1 where this value or `other` is above 0.5, else 0. */
  or(other: ExprInput): Expr {
    return new Expr({ or: [this.node, nodeOf(other)] });
  }
  /** This value, or `other` where this value is missing. Numbers and colors both work. */
  fallback(other: ExprInput): Expr {
    return new Expr({ fallback: [this.node, nodeOf(other)] });
  }
  /** 1 where this value is at most 0.5, else 0. */
  not(): Expr {
    return new Expr({ not: [this.node] });
  }
  /** The value negated. */
  neg(): Expr {
    return new Expr({ neg: [this.node] });
  }
  /** The absolute value. */
  abs(): Expr {
    return new Expr({ abs: [this.node] });
  }
  /** The square root. Negative values give a missing value. */
  sqrt(): Expr {
    return new Expr({ sqrt: [this.node] });
  }
  /** The sine of the value, an angle in radians. */
  sin(): Expr {
    return new Expr({ sin: [this.node] });
  }
  /** The cosine of the value, an angle in radians. */
  cos(): Expr {
    return new Expr({ cos: [this.node] });
  }
  /** The largest whole number at most the value. */
  floor(): Expr {
    return new Expr({ floor: [this.node] });
  }
  /** The natural logarithm. Values at most 0 give a missing value. */
  ln(): Expr {
    return new Expr({ ln: [this.node] });
  }
  /** e raised to the value. */
  exp(): Expr {
    return new Expr({ exp: [this.node] });
  }

  /** Whether a text field equals `text`, plain text read as neither a field nor a color. */
  is(text: string): Expr {
    return new Expr({ is: [this.node, text] });
  }

  /**
   * The result of the first case this value equals, else `otherwise`, which defaults to a missing
   * value: `field('kv').match([[69, 1.9], [138, 2.6]])`. A number compares as `eq` does, and a text
   * as `is` does.
   */
  match(
    cases: readonly (readonly [value: number | string, result: ExprInput])[],
    otherwise: ExprInput = null,
  ): Expr {
    return new Expr({
      match: this.node,
      cases: cases.map(([value, result]): [number | string, ExprNode] => [value, nodeOf(result)]),
      otherwise: nodeOf(otherwise),
    });
  }

  /**
   * Whether a text field contains `text` (plain text), ignoring case. In a mark, the field must be
   * in the mark's own table.
   */
  contains(text: string): Expr {
    return new Expr({ contains: [this.node, text] });
  }

  /**
   * Maps the value to a color through `map`, a catalog name or custom colors. The domain fits the
   * values shown unless set with {@link Mapped.domain}.
   */
  colormap(map: Colormap): Mapped {
    return new Mapped({ colormap: map, value: this.node });
  }

  /**
   * Maps the value onto `[low, high]`, clamped. The domain fits the values shown unless set with
   * {@link Mapped.domain}. The mapping is linear unless given a {@link Mapped.exponent}.
   */
  scale(low: number, high: number): Mapped {
    return new Mapped({ scale: [low, high], value: this.node });
  }
}

/** A value mapped through a colormap or onto a range. Its input domain and its curve can be set. */
export class Mapped extends Expr {
  /**
   * Sets the input values that map to the ends of the colormap or range. `'all'` spans every value
   * the input takes, in every frame of a sampled field, so colors stay put as `at` moves. Every mark
   * of a view that maps the same input through the same colormap, or onto a range, shares it, so a
   * quantity spread across tables takes one scale. Its input is a field of the row, or joined to it,
   * times a value plus a value, which may each read fields without frames, of the row or joined to
   * it: `field('v').mul(field('base'))` spans each row's values at its own base. Without it, the
   * domain fits the values shown.
   */
  domain(low: number, high: number): Mapped;
  domain(all: 'all'): Mapped;
  domain(low: number | 'all', high?: number): Mapped {
    const domain = low === 'all' ? low : ([low, high!] as [number, number]);
    return new Mapped({ ...(this.node as ScaleNode | ColormapNode), domain });
  }

  /**
   * Sets the value that maps to the middle. A domain that fits the values shown, or `'all'` of
   * them, then reaches as far below the center as above it: `center(0)` keeps zero in the middle of
   * a diverging colormap, whatever the values. An {@link Mapped.exponent} measures from the center.
   * A domain given as two values stays as given.
   */
  center(center: number): Mapped {
    return new Mapped({ ...(this.node as ScaleNode | ColormapNode), center });
  }

  /**
   * Maps each value by its distance from the center, or from zero without one, raised to
   * `exponent` with its sign kept. The domain's ends map the same way. `0.5` spreads small values
   * apart as a square root does. It must be above 0. Defaults to 1, a linear mapping.
   */
  exponent(exponent: number): Mapped {
    return new Mapped({ ...(this.node as ScaleNode | ColormapNode), exponent });
  }
}

/** Returns `input`'s JSON form with every field replaced by `f(field)`, in its `{ field }` form. */
function mapFields(input: ExprInput, f: (field: FieldNode) => FieldNode): ExprNode {
  const node = nodeOf(input);
  if (typeof node === 'string') return node.startsWith('$') ? f({ field: node.slice(1) }) : node;
  if (node === null || typeof node !== 'object') return node;
  const map = (child: ExprInput) => mapFields(child, f);
  if ('field' in node) return f(node);
  if ('state' in node) return node;
  if ('when' in node) {
    const cases = node.when.map(([c, v]): [ExprNode, ExprNode] => [map(c), map(v)]);
    return { when: cases, otherwise: map(node.otherwise) };
  }
  if ('match' in node) {
    const cases = node.cases.map(([v, r]): [number | string, ExprNode] => [v, map(r)]);
    return { match: map(node.match), cases, otherwise: map(node.otherwise ?? null) };
  }
  if ('value' in node) return { ...node, value: map(node.value) };
  // A call: its one key names the operation. `is` and `contains` take a plain text after the value.
  const [op, args] = Object.entries(node)[0] as [string, ExprInput[]];
  const mapped = op === 'is' || op === 'contains' ? [map(args[0]), args[1]] : args.map(map);
  return { [op]: mapped } as ExprNode;
}

const state = (name: State): Expr => new Expr({ state: name });

/**
 * Reads field `name` of each row. In JSON it is `'$name'`, or the `{ field }` form after `from()`,
 * `of()`, `step()`, or `lag()`.
 */
export const field = (name: string): Expr => new Expr(`$${name}`);
/** Whether the row is selected. */
export const selected = (): Expr => state('selected');
/** Whether the row is hovered: under the pointer, stepped to by the keyboard, or set by `view.hovered`. */
export const hovered = (): Expr => state('hovered');
/**
 * Whether the row is one reference from a selected or hovered row: a row it references, or one
 * that references it, such as a branch of a selected bus. The selected row may be one a linked view
 * shares.
 */
export const related = (): Expr => state('related');
/** CSS pixels from a vertex to the pointer. Vertex marks only, and not in a vertex's position. */
export const pointer = (): Expr => state('pointer');
/** Seconds since the view was created. A mark that reads it redraws every frame. */
export const elapsed = (): Expr => state('elapsed');
/** The camera's zoom: the web mercator level on the earth, log₂ CSS pixels per unit elsewhere. */
export const zoom = (): Expr => state('zoom');
/**
 * The axis coordinate shown, which a sampled field is read at. In the color of a line on a plot,
 * mapped through a colormap, each sample's own.
 */
export const coordinate = (): Expr => state('coordinate');

/**
 * A size in position units (degrees on the earth) in any space, so it scales as the view zooms.
 * `limits` bound its size on screen in CSS pixels: `units('$r', { atLeast: 2 })` grows with the
 * map and never shrinks below 2 pixels. A limit is a number, or each row's own:
 * `units('$r', { atMost: '$px' })` stops each row growing at its own pixels. A marker keeps its
 * proportions, and the limits apply to its larger side. Given only a number, the result also works
 * as a theme length.
 */
export function units(size: number): { units: number };
export function units(size: ExprInput, limits?: Omit<Units, 'units'>): Units;
export function units(size: ExprInput, limits: Omit<Units, 'units'> = {}): Units {
  return { units: nodeOf(size), ...limits };
}

/**
 * A length given in meters, in degrees of arc: the earth's unit for positions, elevations, and
 * sizes in `units`. A degree is 111,194.93 meters on a sphere of the earth's mean radius.
 */
export function meters(length: ExprInput): Expr {
  return new Expr({ div: [nodeOf(length), 111_194.93] });
}

/** One case of a conditional: a condition, and the value it selects. */
type Case = [condition: ExprNode, value: ExprNode];

/**
 * Starts a conditional. `when(c).then(a).when(d).then(b).otherwise(e)` takes the value of the first
 * case whose condition holds, else `e`. The values may be numbers, colors, or a text field and
 * `null`, whichever the option takes.
 */
export function when(condition: ExprInput): When {
  return new When(nodeOf(condition));
}

/** A conditional's first condition. `then` gives its value. */
class When {
  /** @internal */
  constructor(private readonly condition: ExprNode) {}

  /** Sets the value where the condition holds. */
  then(value: ExprInput): Then {
    return new Then([[this.condition, nodeOf(value)]]);
  }
}

/** A conditional's cases so far. Add a case with `when`, or finish with `otherwise`. */
class Then {
  /** @internal */
  constructor(private readonly cases: readonly Case[]) {}

  /** Adds a case, tried when no earlier condition holds. */
  when(condition: ExprInput): Next {
    return new Next(this.cases, nodeOf(condition));
  }

  /** Sets the value where no condition holds, and returns the finished conditional. */
  otherwise(value: ExprInput): Expr {
    return new Expr({ when: [...this.cases], otherwise: nodeOf(value) });
  }
}

/** A conditional's next condition. `then` gives its value. */
class Next {
  /** @internal */
  constructor(
    private readonly cases: readonly Case[],
    private readonly condition: ExprNode,
  ) {}

  /** Sets the value where this condition holds. */
  then(value: ExprInput): Then {
    return new Then([...this.cases, [this.condition, nodeOf(value)]]);
  }
}

/** RGBA pixels with straight alpha, rows top to bottom. A browser `ImageData` has this shape. */
export interface RgbaImage {
  /** The width in pixels. */
  width: number;
  /** The height in pixels. */
  height: number;
  /** 4 bytes per pixel, red, green, blue, and alpha, row after row. */
  data: Uint8ClampedArray;
}

/**
 * A symbol marker: each row shows `paths[index]`, SVG path data drawn in the row's color. A path's
 * coordinates run from -1 to 1 across the square of the marker's smaller side, x right and y down.
 */
export function symbol(
  paths: string | readonly string[],
  options: {
    /** Each row's path index, from 0. Defaults to 0. */
    index?: ExprInput;
    /** The width the path is stroked at, in CSS pixels or `units(n)`. Without it, the path is filled. */
    stroke?: number | { units: number };
  } = {},
): Marker {
  return { symbol: { paths: typeof paths === 'string' ? [paths] : [...paths], ...options } };
}

/**
 * An icon marker: each row shows `images[index]`, fitted in the marker's box, with `index` counting
 * from 0. The pixels are copied into the marker.
 */
export function icon(images: readonly RgbaImage[], index: ExprInput): Marker {
  return {
    icon: {
      images: images.map((image) => ({
        size: [image.width, image.height],
        rgba: Array.from(image.data),
      })),
      index,
    },
  };
}
