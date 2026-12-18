// Curated daily fallback quotes and time-of-day personal greetings for the Welcome screen.
// Pure and zero-DOM so `node --test` tests it directly and the Welcome screen renders
// instantaneously without waiting on the network.

export const CURATED_QUOTES = [
  {
    quote: "Simplicity is prerequisite for reliability.",
    author: "Edsger W. Dijkstra",
  },
  {
    quote:
      "Programs must be written for people to read, and only incidentally for machines to execute.",
    author: "Harold Abelson",
  },
  {
    quote:
      "Perfection is achieved, not when there is nothing more to add, but when there is nothing left to take away.",
    author: "Antoine de Saint-Exupéry",
  },
  {
    quote: "Less, but better.",
    author: "Dieter Rams",
  },
  {
    quote: "Clarity is the counterbalance of profound thoughts.",
    author: "Luc de Clapiers",
  },
  {
    quote: "The details are not the details. They make the design.",
    author: "Charles Eames",
  },
  {
    quote: "Take a breath. Good craft is never hurried.",
    author: "Postil",
  },
  {
    quote: "We are what we repeatedly do. Excellence, then, is not an act, but a habit.",
    author: "Will Durant",
  },
  {
    quote: "Controlling complexity is the essence of computer programming.",
    author: "Brian Kernighan",
  },
  {
    quote: "Nature does not hurry, yet everything is accomplished.",
    author: "Lao Tzu",
  },
  {
    quote: "First, solve the problem. Then, write the code.",
    author: "John Johnson",
  },
  {
    quote: "Make it work, make it right, make it fast.",
    author: "Kent Beck",
  },
  {
    quote:
      "Quiet minds cannot be perplexed or frightened, but go on in fortune or misfortune at their own private pace.",
    author: "Robert Louis Stevenson",
  },
  {
    quote: "The art of programming is the art of organizing complexity.",
    author: "Edsger W. Dijkstra",
  },
  {
    quote: "Good design is as little design as possible.",
    author: "Dieter Rams",
  },
  {
    quote: "Well begun is half done.",
    author: "Aristotle",
  },
  {
    quote: "A good reader is as rare as a good writer.",
    author: "Jorge Luis Borges",
  },
  {
    quote: "How we spend our days is, of course, how we spend our lives.",
    author: "Annie Dillard",
  },
  {
    quote: "Slow down and everything you are chasing will come around and catch you.",
    author: "John De Paola",
  },
  {
    quote: "Small, steady steps build systems that last.",
    author: "Postil",
  },
  {
    quote:
      "You have power over your mind — not outside events. Realize this, and you will find strength.",
    author: "Marcus Aurelius",
  },
  {
    quote: "The best way to predict the future is to invent it.",
    author: "Alan Kay",
  },
  {
    quote: "Attention is the rarest and purest form of generosity.",
    author: "Simone Weil",
  },
  {
    quote: "Reading well is one of the great pleasures that solitude can afford you.",
    author: "Harold Bloom",
  },
  {
    quote: "The function of good software is to make the complex appear to be simple.",
    author: "Grady Booch",
  },
  {
    quote: "In the midst of movement and chaos, keep stillness inside of you.",
    author: "Deepak Chopra",
  },
  {
    quote: "Simple things should be simple, complex things should be possible.",
    author: "Alan Kay",
  },
  {
    quote: "Truth can only be found in one place: the code.",
    author: "Robert C. Martin",
  },
  {
    quote: "Do fewer things, with greater care.",
    author: "Postil",
  },
  {
    quote:
      "The most important property of a program is whether it accomplishes the intention of its user.",
    author: "C. A. R. Hoare",
  },
];

export function dailyFallbackQuote(date = new Date()) {
  const start = new Date(date.getFullYear(), 0, 0);
  const diff = date - start;
  const dayOfYear = Math.max(0, Math.floor(diff / 86_400_000));
  return CURATED_QUOTES[dayOfYear % CURATED_QUOTES.length];
}

export function nextFallbackQuote(currentText = "") {
  const idx = CURATED_QUOTES.findIndex((entry) => entry.quote === currentText);
  const next = idx >= 0 ? (idx + 1) % CURATED_QUOTES.length : 0;
  return CURATED_QUOTES[next];
}

// The part of the day at `date`, by its hour: the screen greets and colours by it.
export function partOfDay(date = new Date()) {
  const hour = date.getHours();
  if (hour >= 5 && hour < 12) return "morning";
  if (hour >= 12 && hour < 18) return "afternoon";
  if (hour >= 18 && hour < 23) return "evening";
  return "night";
}

// What stands over the greeting: the part of the day, and the day, in the reader's `locale`.
export function dayLine(date = new Date(), locale = undefined) {
  const day = date.toLocaleDateString(locale, { weekday: "long", day: "numeric", month: "long" });
  const part = partOfDay(date);
  const said = part === "night" ? "Late night" : `Good ${part}`;
  return `${said} · ${day}`;
}
