import { login } from '../auth';

export function handleLogin(body: { email: string; password: string }): boolean {
  return login(body.email, body.password);
}
