import { shell } from './ru/shell';
import { views } from './ru/views';
import { wave } from './ru/wave';
import { modals } from './ru/modals';

export const ru: Record<string, string> = {
  ...shell,
  ...views,
  ...wave,
  ...modals,
};

export default ru;
