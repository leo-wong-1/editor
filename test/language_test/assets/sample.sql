-- TODO: keyword in a comment
CREATE TABLE users (
    id          BIGINT PRIMARY KEY,
    name        VARCHAR(64) NOT NULL DEFAULT 'anon',
    balance     NUMERIC(10, 2) CHECK (balance >= 0),
    created_at  TIMESTAMP WITH TIME ZONE DEFAULT now()
);

/* block comment */
WITH recent AS (
    SELECT u.id, u.name, COUNT(o.id) AS orders
    FROM users u
    LEFT JOIN orders o ON o.user_id = u.id AND o.total > 9.99
    WHERE u.created_at BETWEEN '2024-01-01' AND CURRENT_DATE
    GROUP BY u.id, u.name
    HAVING COUNT(o.id) > 0
)
SELECT name, orders, CASE WHEN orders > 10 THEN 'vip' ELSE NULL END AS tier
FROM recent
ORDER BY orders DESC
LIMIT 20;

UPDATE users SET balance = balance * 1.05 WHERE id IN (1, 2, 3);
