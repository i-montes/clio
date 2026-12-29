// The images Clio shows (S-101): Markdown names one `image:<id>`, and the server gives it at `/api/image/<id>`.

const ID = "[0-9a-f]{32}";
export const imageAt = (id: string) => `/api/image/${id}`;

/** Where the image that Markdown names is; null: it names none of Clio's, and nothing is fetched. */
export const imageSrc = (href: string) => (new RegExp(`^image:${ID}$`).test(href) ? imageAt(href.slice(6)) : null);
/** The way back: how Markdown names the image drawn at `src`. */
export const imageHref = (src: string) => {
  const id = new RegExp(`^/api/image/(${ID})$`).exec(src)?.[1];
  return id ? `image:${id}` : null;
};
