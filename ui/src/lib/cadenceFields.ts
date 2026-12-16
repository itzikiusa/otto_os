/** cadence::check_at accepts H:MM and an omitted time defaults to 09:00.
 *  HTML time controls only accept HH:MM. */
export function pickerTime(at: unknown): string {
  if (typeof at !== 'string') return '09:00';
  return /^\d:\d{2}$/.test(at) ? '0' + at : at;
}

export function intervalProblem(minutes: number): string {
  if (!(minutes >= 5)) return 'The shortest interval is 5 minutes';
  return Number.isInteger(minutes) && minutes <= 525_600 ? '' : 'Enter a whole number of minutes from 5 to 525,600.';
}
