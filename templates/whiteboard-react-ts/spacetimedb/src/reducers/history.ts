import { actOnBoard } from '../board/access';
import { revert } from '../board/history';
import spacetimedb from '../schema';

export const undo = spacetimedb.reducer(ctx =>
  revert(ctx, actOnBoard(ctx), 'Undo')
);

export const redo = spacetimedb.reducer(ctx =>
  revert(ctx, actOnBoard(ctx), 'Redo')
);
