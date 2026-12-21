/** The types of the recording protocol, written by `node npm/build.mjs schema` from `npm/schema.json`. Do not edit. */

/** What one listener takes of a recording's batches, and what its reader holds of them. */
export interface LiveTaker {
  /** The fields it takes, each a table and a field. Every field without them. */
  names?: [string, string][] | null;
  /**
   * The files its reader holds of those it takes, in ascending order. Without them and with `names`,
   * its reader follows the fields from a checkpoint of the batches before. With neither, its reader
   * holds every field.
   */
  held?: number[] | null;
}

/** One step of a recording's writer. */
export type RecordingCommand =
  | /** Appends batch `seq` from the bytes beside the command, and answers each taker's packet. */ {
      kind: 'append';
      /** The batch's number, in decimal. */
      seq: string;
      /** Who takes the batches from this one on, when that changed. */
      takers?: LiveTaker[] | null;
    }
  | {
      /** Answers the head as it stands: its dataset, and the checkpoint that opens it again. */
      kind: 'capture';
    }
  | /** Pins the spans completed since the last publication, or with `final`, every entry. */ {
      kind: 'archive';
      /** Whether the recording ends with this archive. */
      final: boolean;
    }
  | /** Answers the next pinned spans that fit `bytes` together, at most eight. */ {
      kind: 'next';
      /** The room the host reserved for them. */
      bytes: number;
    }
  | {
      /** Answers what publishes the pinned spans, once the store holds them. */
      kind: 'publish';
    }
  | {
      /** Drops the pinned spans. */
      kind: 'unpin';
    }
  | {
      /**
       * Answers a checkpoint of the head and the index that names it. Answers nothing when the store's
       * checkpoint already holds the last batch and all that is archived.
       */
      kind: 'checkpoint';
    }
  | {
      /** Answers the index that ends the recording at the last batch. */
      kind: 'end';
    }
  | {
      /** The store holds the index last answered. */
      kind: 'adopt';
    };

/**
 * A recording's head at one batch: what opens it again with the dataset in `data`. Counts are
 * written in decimal, so JavaScript reads them without rounding.
 */
export interface LiveCheckpoint {
  /** The last batch the head took. */
  seq: string;
  /** The fields the rows of `archived`, `last` and `indexes` are for, in file order. */
  fields: LiveField[];
  /** Per field and level, the end of the entries archived. */
  archived: string[][];
  /** Each field's last coordinate. */
  last: (number | null)[];
  /** Each field's index of its coordinates, which only the recording reads. */
  indexes: unknown[];
  /** Whether the recording ended at this batch. */
  final: boolean;
  /** The file of the head's dataset. Empty for a head captured in memory. */
  data: string;
}

/** What a recording's store holds of it after one batch. */
export interface LiveCoverage {
  /** The batch the archive was written after. */
  seq: string;
  /** Per field, in file order, and level, the end of the entries archived. */
  archived: string[][];
  /** Whether every entry is archived and the recording has ended. */
  final: boolean;
}

/** A recorded field as `live.json` lists it. Its files hold spans of `chunk` entries. */
export interface LiveField {
  /** Its table. */
  table: string;
  /** Its name. */
  field: string;
  /** The entries a span holds: a multiple of 8 from 8 to 2^20. */
  chunk: number;
}

/** `live.json`: where a recording stands in its store. See `docs/formats.md`. */
export interface LiveIndex {
  /** The recording's name: 1 to 128 ASCII letters, digits, underscores, or hyphens. */
  recording: string;
  /** Every field that has joined, in file order: at least the checkpoint's. */
  fields: LiveField[];
  /** The entries per span every field takes, or 0 for each field's own. */
  chunk: number;
  /** The most bytes of entries not yet archived. */
  maxPendingBytes: number;
  /** The path of a span, with `{field}`, `{level}` and `{index}` in place of its numbers. */
  url: string;
  /** Where readers and a resumed writer start. */
  checkpoint: LiveCheckpoint;
  /** What the store holds. */
  published: LiveCoverage;
  /** The last batch of a recording whose finish began, which takes none after it. */
  ending: string | null;
}

/** What the host reads of a command's answer. */
export interface RecordingReply {
  /** Whether an append completed a span the archive can store. */
  ready?: boolean;
  /** The recording's fields in file order, after an append some joined with. */
  fields?: LiveField[];
  /** The takers as they stand, after an append that changed what their readers hold. */
  takers?: LiveTaker[];
  /** The checkpoint that opens a captured head, as JSON. */
  at?: string;
  /**
   * An upper bound on the bytes of the next pinned span, or 0 after the last. Absent from an archive
   * that pinned nothing.
   */
  nextBytes?: number;
}
