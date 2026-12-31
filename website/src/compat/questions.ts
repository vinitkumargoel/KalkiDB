export interface Question { q: string; a: string; href?: string; link?: string }
/** The questions of a page as structured data. */
export const faq = (all: Question[]) => ({
  "@type": "FAQPage",
  mainEntity: all.map(({ q, a }) => ({ "@type": "Question", name: q, acceptedAnswer: { "@type": "Answer", text: a } })),
});
