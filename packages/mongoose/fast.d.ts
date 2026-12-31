import type { Connection, Mongoose } from "mongoose";
export interface Status {
  /** Is the fast way open right now? */
  ready: boolean;
  /** Why this connection has none at all, if so. */
  why?: string;
  /** Operations that went the fast way. */
  fast: number;
  /** Operations of the same kinds that MongoDB's driver did, by the reason. */
  driver: { [reason: string]: number };
}
/** What went which way since this connection was opened. */
export function status(connection: Connection): Status;
/** Speeds up another copy of Mongoose than the one that `require("mongoose")` finds. */
export function speedUp(mongoose: Mongoose): void;
