import { useSyncExternalStore } from 'react';

export type Store<T> = {
  get(): T;
  set(next: T | ((prev: T) => T)): void;
  subscribe(listener: () => void): () => void;
};

export const createStore = <T>(initial: T): Store<T> => {
  let value = initial;
  const listeners = new Set<() => void>();
  return {
    get: () => value,
    set(next) {
      const updated =
        typeof next === 'function' ? (next as (prev: T) => T)(value) : next;
      if (Object.is(updated, value)) return;
      value = updated;
      listeners.forEach(listener => listener());
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
};

/** `select` must return a stored value or a primitive, never a new object. */
export const useStore = <T, S = T>(
  store: Store<T>,
  select: (value: T) => S = value => value as unknown as S
) => useSyncExternalStore(store.subscribe, () => select(store.get()));
