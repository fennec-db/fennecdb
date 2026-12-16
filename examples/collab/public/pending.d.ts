// Types for the tests, which import the page's modules as they are served.
export const EDITED: string;
export const REVEALED: string;
export function faceDown(board: { phase?: string } | null | undefined): boolean;
export function stamp(me: string): string;
export class Pending {
  inflight: Set<string>;
  answered: Map<string, { op: string; body: string }>;
  echoing: Set<string>;
  moved: Map<string, string>;
  constructor(storage: { getItem(k: string): string | null; setItem(k: string, v: string): void }, name: string);
  list(): any[];
  forCard(key: string): any;
  put(entry: any, replacing?: string | null): void;
  drop(op: string): void;
}
export interface Ctx {
  db: any;
  store: Pending;
  me: string;
  fresh?: (key: string) => Promise<void>;
  guard?: boolean;
  tab?: string;
  alive?: (tab: string) => boolean;
}
export function edit(ctx: Ctx, card: Record<string, any>, text: string): Promise<any>;
export function resolve(ctx: Ctx, entry: any, tries?: number): Promise<any>;
export function choose(ctx: Ctx, note: any, text: string | null): Promise<any>;
export function reconcile(ctx: Ctx, landed: (key: string, op: string) => Promise<boolean>, before?: number): Promise<{ landed: any[]; merged: any[]; notes: any[]; removed: any[]; up: any[]; lost: any[]; refused: any[] }>;
export function insertCard(ctx: Ctx, doc: Record<string, any>): Promise<{ key?: string; up?: boolean; refused?: any; lost?: any }>;
export function reseeded(db: any): (key: string) => Promise<void>;
export function echoed(db: any, key: string, field: string, op: string, me: string, ms?: number): Promise<any>;
