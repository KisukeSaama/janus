/**
 * A translation of a namespace: the English shape with its values widened to plain strings. Every
 * `fr/<namespace>.ts` is typed with it against its English twin, so a missing key fails to compile.
 */
export type Messages<T> = { [K in keyof T]: T[K] extends string ? string : Messages<T[K]> };
