// Every address nothing else answers. With two root layouts there is no page of Next's own that could, so this one does.
import { notFound } from "next/navigation";

export default function Missing() {
  notFound();
}
