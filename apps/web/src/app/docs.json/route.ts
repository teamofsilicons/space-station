// Every document as one static file: what the station's docs tab and its search read.
import { loadDocs } from "../../docs-content";

export const dynamic = "force-static";
export const GET = () => Response.json(loadDocs());
