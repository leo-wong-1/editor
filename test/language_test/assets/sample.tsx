import { useState, type ReactNode } from "react";

interface Props {
  title: string;
  items: readonly string[];
  children?: ReactNode;
}

// TODO: keyword in a comment
export function List({ title, items, children }: Props) {
  const [selected, setSelected] = useState<number | null>(null);
  return (
    <section className="list" data-count={items.length}>
      <h1 style={{ fontWeight: 600 }}>{title}</h1>
      {/* a JSX comment */}
      <ul>
        {items.map((item, index) => (
          <li key={item} onClick={() => setSelected(index)} aria-selected={index === selected}>
            {index + 1}. {item} &amp; more
          </li>
        ))}
      </ul>
      {children ?? <Empty />}
    </section>
  );
}

const Empty = () => <p>Nothing here</p>;
