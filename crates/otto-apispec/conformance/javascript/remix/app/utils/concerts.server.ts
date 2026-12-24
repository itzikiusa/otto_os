export interface Concert {
  id: number;
  title: string;
  price: number;
  soldOut: boolean;
  tags: string[];
}

export const concert: Concert = { id: 1, title: 'Strings', price: 12.5, soldOut: false, tags: ['classic'] };
