import { Router } from 'spacetimedb/server';
import { dbIndex, dbTable } from './db_view';
import { fileServe, pruneFiles, putFile } from './files';
import { home, homeRedirect } from './home';
import { init } from './owner';
import {
  commentsJson,
  postComment,
  postGet,
  prunePosts,
  putPost,
} from './posts';
import { ROUTES } from './routes';
import spacetimedb from './schema';

export default spacetimedb;

export {
  commentsJson,
  dbIndex,
  dbTable,
  fileServe,
  home,
  homeRedirect,
  init,
  postComment,
  postGet,
  pruneFiles,
  prunePosts,
  putFile,
  putPost,
};

const readRoutes = [
  { path: ROUTES.root, handler: homeRedirect },
  { path: ROUTES.home, handler: home },
  { path: ROUTES.post, handler: postGet },
  { path: ROUTES.commentsApi, handler: commentsJson },
  { path: ROUTES.db, handler: dbIndex },
  { path: ROUTES.dbTable, handler: dbTable },
  { path: ROUTES.files, handler: fileServe },
];

// a GET route does not answer HEAD
export const router = spacetimedb.httpRouter(
  readRoutes
    .reduce(
      (routes, { path, handler }) =>
        routes.get(path, handler).head(path, handler),
      new Router()
    )
    .post(ROUTES.post, postComment)
);
