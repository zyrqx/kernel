import { login } from '../src/auth/login';

if (!login('a@b.com', 'secret')) throw new Error('login should succeed');
