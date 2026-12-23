import { json, type LoaderFunctionArgs } from '@remix-run/node';

export function loader({ params }: LoaderFunctionArgs) {
  return json({ hall: params.hall, seat: params.seat });
}
