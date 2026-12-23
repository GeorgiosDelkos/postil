// The key of a seat. The box office types "a12", the site sends "A12".
export function seatKey(show, seat) {
  return `${show}/${seat.trim().toUpperCase()}`;
}
