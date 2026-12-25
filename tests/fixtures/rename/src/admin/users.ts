// Imported under another name, through a tsconfig path alias.
import { login as signIn } from '@/auth/login';

export function adminSignIn(email: string, pw: string): boolean {
  return signIn(email, pw);
}
