// Types for the tests, which import the page's modules as they are served.
export function tokens(s: string | null | undefined): string[];
export function merge3(mine: string, base: string, theirs: string): { clean: boolean; text: string | null; conflicts: { mine: string; base: string; theirs: string }[] };
