/** A room owns one prompt and one in-flight send, even while the Chat
 * pane is unmounted for a reconnect or a switch to the terminal. */
export class RoomComposer {
  draft = $state('');
  sending = $state(false);
  stopping = $state(false);
  sendError = $state('');
}
