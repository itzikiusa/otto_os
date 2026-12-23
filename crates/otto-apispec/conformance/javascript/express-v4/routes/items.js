const { Router } = require('express');

const router = Router();
const sub = Router({ mergeParams: true });

router.get('/items', (req, res) => {
  res.json({ items: [{ id: 1, name: 'rice' }], theme: req.cookies.theme });
});
router.get('/items/:itemId([0-9a-f]{24})', (req, res) => res.json({ id: req.params.itemId }));
router.use('/items/:itemId/notes', sub);
sub.get('/', (req, res) => res.json([{ text: 'eat soon' }]));
sub.delete('/:noteId', (req, res) => res.status(204).end());

exports.router = router;
