// A long list that only keeps the rows on screen, so thousands of songs scroll
// as smoothly as ten.

const SPARE_ROWS = 6;

export class List {
  #view;
  #space;
  #make;
  #fill;
  #rows = new Map();
  #spare = [];
  #waiting = false;
  items = [];

  /** `make` builds an empty row, `fill` shows an item in it. All rows are equally high. */
  constructor(view, { make, fill, choose }) {
    this.#view = view;
    this.#make = make;
    this.#fill = fill;
    this.#space = Object.assign(document.createElement('div'), { className: 'space' });
    view.append(this.#space);
    view.addEventListener('scroll', () => this.#soon(), { passive: true });
    new ResizeObserver(() => this.#soon()).observe(view);
    view.addEventListener('click', (event) => {
      const row = event.target.closest('.row');
      if (row) choose(this.items[row.dataset.index], Number(row.dataset.index));
    });
  }

  /** Shows a new list from its top, or a newer state of the same list where it is. */
  replace(items, stay = false) {
    this.items = items;
    if (!stay) this.#view.scrollTop = 0;
    this.update();
  }

  add(items) {
    this.items = this.items.concat(items);
    this.update();
  }

  #soon() {
    if (this.#waiting) return;
    this.#waiting = true;
    requestAnimationFrame(() => {
      this.#waiting = false;
      this.#layout(false);
    });
  }

  /** Shows the items again after they, or what is active, changed. */
  update() { this.#layout(true); }

  #layout(refill) {
    const height = parseFloat(getComputedStyle(this.#view).getPropertyValue('--row'));
    this.#space.style.height = `${this.items.length * height}px`;
    const { scrollTop, clientHeight, scrollHeight } = this.#view;
    // Rows fade out at the end of the list unless it is scrolled to its end.
    this.#view.classList.toggle('more', scrollHeight - scrollTop - clientHeight > 8);
    const first = Math.max(Math.floor(scrollTop / height) - SPARE_ROWS, 0);
    const end = Math.min(Math.ceil((scrollTop + clientHeight) / height) + SPARE_ROWS, this.items.length);
    for (const [index, row] of this.#rows) {
      if (index >= first && index < end) continue;
      this.#rows.delete(index);
      row.hidden = true;
      this.#spare.push(row);
    }
    // From the last to the first, so each new row can be put before the next one:
    // screen readers follow the order in the page, not the one on screen.
    for (let index = end - 1; index >= first; index--) {
      let row = this.#rows.get(index);
      if (row && !refill) continue;
      if (!row) {
        row = this.#spare.pop() ?? this.#make();
        this.#space.insertBefore(row, this.#rows.get(index + 1) ?? null);
        this.#rows.set(index, row);
        row.hidden = false;
        row.dataset.index = index;
        row.style.transform = `translateY(${index * height}px)`;
        row.setAttribute('aria-posinset', index + 1);
      }
      row.setAttribute('aria-setsize', this.items.length);
      this.#fill(row, this.items[index]);
    }
  }
}
