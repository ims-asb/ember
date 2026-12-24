// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

/** What a receipt amounts to right now. */
export type ReceiptStatus =
  /** No holds, and the server verified at least some of the time. */
  | "verified"
  /** Something needs a reviewer's eye. No time is verified until then. */
  | "held"
  /** Held on Ember's public page, but a reviewer of your program released it. */
  | "released"
  /** No holds, but none of the time is verified. The notes say why. */
  | "unverified"
  /** The account is suspended, so Ember shows nothing about the receipt. */
  | "suspended";

export interface ReceiptTime {
  /** The hours the person claimed. */
  claimedSecs: number;
  /** The person's own time, as the server worked it out from the log. */
  personSecs: number;
  /** Time the AI ran with no sign of the person. Shown, never counted. */
  aiAloneSecs: number;
  /**
   * The time that counts: checked by the server, counted once, 0 while held.
   * With a program key this is your program's number, holds you released included.
   */
  verifiedSecs: number;
}

/** Your program's own view of the receipt. Only there with a program key. */
export interface ProgramView {
  slug: string;
  /** Whether the receipt is on your program's review list. */
  listed: boolean;
  /**
   * Why it isn't: the person is on no crew, is on one with another linked
   * project (or none), or it wasn't found in the weeks that were searched.
   */
  notListedBecause: "not_on_roster" | "other_project" | "not_found" | null;
  /** Your reviewers' latest decision. Null when not listed. */
  state: "pending" | "approved" | "rejected" | null;
  approvedSecs: number | null;
  /** Whether a reviewer may release the hold. */
  canRelease: boolean;
  releasedAt: Date | null;
  crew: string | null;
  team: string | null;
}

export interface Receipt {
  id: string;
  /** The receipt page, built from your own server setting and never from the link you passed in. */
  url: string;
  status: ReceiptStatus;
  /** Whose receipt it is on Ember. It may not be your submitter: compare the two yourself. */
  username: string;
  /**
   * "Private project" for a private one. With a program key it is the real
   * name, so when `private` is true show it to your organizers only.
   */
  project: string;
  private: boolean;
  submittedAt: Date | null;
  /** The time window the receipt covers. Null for a private project: Ember doesn't say. */
  window: { from: Date; to: Date } | null;
  time: ReceiptTime;
  /** Each one stops verified time. Written partly from the submitter's data: escape before showing. */
  holds: string[];
  /** For a reviewer to read. They never stop time. Escape before showing. */
  notes: string[];
  /**
   * Null when no program key is set. For your organizers only: anyone can paste
   * anyone's link, so build a submitter's page from a check without a key.
   */
  program: ProgramView | null;
}

export type EmberErrorCode =
  /** The client was set up wrong. */
  | "config"
  /** Not a receipt link or id. */
  | "bad_link"
  /** A link to some other server. Nothing was sent to it. */
  | "wrong_server"
  /** The server has no such receipt. */
  | "not_found"
  /** The program key is unknown or revoked, or belongs to another program. */
  | "bad_key"
  /** Too many requests. See `retryAfterSecs`. */
  | "rate_limited"
  /** The server couldn't be reached, or took too long. */
  | "unreachable"
  /** The server answered with something this library doesn't understand. */
  | "bad_response";

export class EmberError extends Error {
  readonly name: "EmberError";
  readonly code: EmberErrorCode;
  readonly retryAfterSecs: number | null;
  /** True for a passing problem: the same check may work later. */
  readonly temporary: boolean;
  constructor(code: EmberErrorCode, message: string, retryAfterSecs?: number | null);
}

export interface EmberOptions {
  /** Your Ember server, like "https://ember.example.org". The only host ever contacted. */
  server: string;
  /** Your program's slug. Goes together with `programKey`. */
  program?: string | undefined;
  /** From `ember-server programs key <slug>`. Server side only: never ship it to a browser. */
  programKey?: string | undefined;
  /** Default 20,000. */
  timeoutMs?: number | undefined;
  /** For tests, or a runtime without a global `fetch`. */
  fetch?: typeof globalThis.fetch | undefined;
}

export class Ember {
  constructor(options: EmberOptions);
  /** The server's origin. */
  readonly server: string;
  readonly program: string | null;
  /** Check one receipt, given its link or its 32-character id. Rejects with an `EmberError`. */
  check(linkOrId: string): Promise<Receipt>;
}

/** The receipt id in a link to `server` (or a bare id). Throws an `EmberError`. Sends nothing. */
export function parseReceiptLink(linkOrId: string, server: string): string;

/** One plain sentence on where the receipt stands. */
export function statusText(receipt: Receipt): string;

/** 7800 -> "2h 10m" */
export function duration(secs: number): string;

/** 7800 -> 2.17 */
export function hours(secs: number): number;
