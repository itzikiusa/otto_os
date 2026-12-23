export interface Shoot {
  id: number;
  title: string;
  hours: number;
  paid: boolean;
  tags: string[];
}

export const shoot: Shoot = { id: 1, title: 'Portrait', hours: 2.5, paid: false, tags: ['studio'] };
