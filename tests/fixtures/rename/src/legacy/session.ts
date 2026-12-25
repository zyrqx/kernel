// A different function that happens to share the name. Not a reference.
function login(user: string): string {
  return `hello ${user}`;
}

export const greet = login;
