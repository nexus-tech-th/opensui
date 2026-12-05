import { describe, expect, it } from 'vitest';
import { breadcrumbs } from './FolderPicker';

const names = (path: string, home: string | null = null) => breadcrumbs(path, home).map((crumb) => crumb.name);
const paths = (path: string, home: string | null = null) => breadcrumbs(path, home).map((crumb) => crumb.path);

describe('folder picker breadcrumbs', () => {
  it('starts folders inside home at ~ so long real paths stay short', () => {
    expect(names('/home/ann/code/shop', '/home/ann')).toEqual(['~', 'code', 'shop']);
    expect(paths('/home/ann/code/shop', '/home/ann')).toEqual(['/home/ann', '/home/ann/code', '/home/ann/code/shop']);
    expect(names('/home/ann', '/home/ann/')).toEqual(['~']);
  });

  it('does not treat a sibling that only shares a prefix with home as inside it', () => {
    expect(names('/home/anna/code', '/home/ann')).toEqual(['/', 'home', 'anna', 'code']);
  });

  it('renders the filesystem root once for folders outside home', () => {
    expect(names('/srv/repos/api', '/home/ann')).toEqual(['/', 'srv', 'repos', 'api']);
    expect(paths('/srv/repos/api')).toEqual(['/', '/srv', '/srv/repos', '/srv/repos/api']);
    expect(names('/')).toEqual(['/']);
  });

  it('handles Windows drive roots, home folders and UNC shares', () => {
    expect(names('C:\\', null)).toEqual(['C:\\']);
    expect(paths('C:\\work\\api')).toEqual(['C:\\', 'C:\\work', 'C:\\work\\api']);
    expect(names('C:\\Users\\Ann\\code', 'c:\\users\\ann')).toEqual(['~', 'code']);
    expect(names('\\\\server\\share\\team')).toEqual(['\\\\server\\share\\', 'team']);
  });
});
