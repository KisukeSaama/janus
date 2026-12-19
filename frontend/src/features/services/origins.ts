/** One origin per line (commas work too); an empty list means any origin. */
export const parseOrigins = (text: string) =>
  text
    .split(/[\n,]/)
    .map((origin) => origin.trim())
    .filter(Boolean);
