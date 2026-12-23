import { json, type LoaderFunctionArgs } from '@remix-run/node';

export const loader = ({ params }: LoaderFunctionArgs) => json({ lang: params.lang ?? 'en' });
