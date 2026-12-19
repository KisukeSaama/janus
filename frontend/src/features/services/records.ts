/**
 * A list as a query returned it, without the holes a malformed answer leaves: the catalogue reader
 * flattens pages, and a page that is not one yields `undefined` entries that would crash a table.
 */
export const listOf = <T,>(data: T[] | undefined): T[] => (Array.isArray(data) ? data.filter((item) => item != null) : []);
