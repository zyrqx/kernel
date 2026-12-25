// A dynamic import with a literal path can still be resolved.
export const routes = {
  '/login': () => import('./plugins/auth'),
};
