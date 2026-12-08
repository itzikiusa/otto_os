SELECT o.id FROM orders o
-- ====
SELECT * FROM orders WHERE status != 'paid'
-- ====
SELECT status, COUNT(*) AS n FROM orders GROUP BY 1 ORDER BY 2 DESC
-- ====
SELECT * FROM orders ORDER BY id
-- ====
SELECT * FROM orders ORDER BY id LIMIT 10 OFFSET 20
-- ====
SELECT o.id, c.name FROM orders o JOIN customers c ON c.id = o.customer_id
-- ====
SELECT o.id, c.name FROM orders o LEFT OUTER JOIN customers c ON o.customer_id = c.id
-- ====
SELECT o.id FROM orders AS o FULL JOIN customers AS c ON o.customer_id = c.id
-- ====
SELECT id FROM orders o JOIN customers c ON o.customer_id = c.id
-- ====
SELECT * FROM orders o JOIN customers c USING (id)
-- ====
SELECT * FROM orders o JOIN customers c ON o.customer_id = c.id AND c.vip = 1
-- ====
SELECT * FROM orders o JOIN customers c ON o.customer_id > c.id
