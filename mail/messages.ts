import type { Message } from './types';

type Sample = [number, string, string, string, string, boolean?, boolean?, string?];
const samples: Sample[] = [
  [0, 'Maya Chen', 'Postcards from the coast', '10:42 AM', 'I finally got around to finishing the illustration from our trip. I kept the colors close to that last evening by the lighthouse.\n\nWhat do you think of this version?', true, true],
  [1, 'Jon Bell', 'Studio review · Thursday', '10:18 AM', 'I moved our design review to 2 pm this Thursday. Could you bring the print samples from last week?\n\nSee you in the studio!', true],
  [2, 'Nora Patel', 'The weekend reading list', '9:36 AM', 'A few things worth reading over coffee this weekend. First up, a field guide to the hidden gardens of the city. I saved you a copy.'],
  [0, 'Eli Brooks', 'Saturday morning ride', '8:51 AM', 'The forecast is looking good for Saturday. How about taking the river trail out to the new bakery?', true],
  [1, 'Sofia Reyes', 'New type specimens', 'Yesterday', 'Here are my notes on the two families we tried. The second one holds up especially well at small sizes.', false, true],
  [2, 'Caleb Wright', 'Your reservation is confirmed', 'Yesterday', 'We have a table for four by the window at 7 pm on Friday. We look forward to seeing you!', true],
  [0, 'Anika Shah', 'Book club picks', 'Monday', 'My vote is for the collection of short stories. Is everyone free next Tuesday evening?'],
  [1, 'Daniel Lee', 'Launch checklist', 'Monday', 'All of the proofs are approved. Just waiting on one final delivery estimate from the printer.', true],
  [2, 'Robin Park', 'Train tickets', 'Sunday', 'Our seats are in coach five. I will meet you at the station fifteen minutes before departure.', true],
  [0, 'Lou Grant', 'Garden plans', 'Sunday', 'Thanks for the seeds. The new beds are almost ready.', false, false, 'Archives'],
  [1, 'Avery Rose', 'Old invitation', 'Friday', 'This event has been rescheduled.', false, false, 'Trash'],
  [0, 'Sam Bailey', 'Dinner plans', 'Thursday', 'Let’s try that little place on the corner. Does seven work?', false, false, 'Sent'],
  [0, 'Gabi Stone', 'Walking map', 'Sunday', 'I marked the two trailheads on the map for our next trip.', true, false, 'Inbox/Later'],
  [1, 'Nico Cho', 'Proof the credits', 'Friday', 'Could you double check the last two names before we go to print?', true, false, 'Inbox/To do'],
  [2, 'Build service', 'Nightly report', '11:07 AM', 'One task failed during the overnight run.', true, false, 'Inbox/Errors'],
  [2, 'Calendar', 'Event moved', 'Wednesday', 'The weekly meeting is now on Thursday.', false, false, 'Inbox/Notifications'],
  [2, 'Jo Diaz', 'Year in review', 'Dec 15', 'Here are the figures from our last quarter.', false, false, 'Archives/2026'],
  [2, 'Robin Park', 'Old train tickets', 'Dec 10', 'Keeping these receipts for the year-end report.', false, false, 'Archives/Old/2025'],
];

export const sampleMail: readonly Message[] = samples.map(
  ([account, name, subject, time, body, unread = false, star = false, folder = 'Inbox'], id) => ({
    id, account, name, subject, time, body, unread, star, folder, sent: folder === 'Sent',
    email: name.toLowerCase().replace(' ', '.') + '@example.org',
  }),
);
