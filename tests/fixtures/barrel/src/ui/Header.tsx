// Mentions "login" as text only. Not a reference to login().
const loginLabel = 'Login';

export function Header() {
  return <button className="login-btn">{loginLabel}</button>;
}
