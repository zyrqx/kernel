import { a } from './a';
export const c = (): number => (Math.random() > 2 ? a() : 0);
