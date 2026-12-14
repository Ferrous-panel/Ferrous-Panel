import { useEffect, useState, useCallback } from 'react';
import { getCsrfToken, setCsrfToken } from '../services/actixGateway';

export function useAuthSession(onAuthenticatedFetch?: () => void) {
  const [sessionToken, setSessionToken] = useState<string | null>(null);
  const [isAuthenticated, setIsAuthenticated] = useState<boolean>(false);
  const [currentUser, setCurrentUser] = useState<{ username: string } | null>(null);

  useEffect(() => {
    try {
      window.localStorage.removeItem('fp_admin_session_token');
      window.localStorage.removeItem('fp_admin_user');
    } catch {
      // ignore storage cleanup errors
    }

    let isMounted = true;
    const verifySession = async () => {
      try {
        const res = await fetch('/api/auth/session', {
          credentials: 'same-origin',
          headers: { 'X-Requested-With': 'FerrousPanel-UI' }
        });
        if (!isMounted) return;

        if (res.ok) {
          const data = await res.json();
          if (data && data.authenticated) {
            setCsrfToken(typeof data.csrfToken === 'string' ? data.csrfToken : null);
            setSessionToken('cookie-session');
            setIsAuthenticated(true);
            setCurrentUser({
              username: data.user?.username || 'admin_ferrous'
            });
            return;
          }
        }

        if (res.status === 401) {
          setCsrfToken(null);
          setSessionToken(null);
          setIsAuthenticated(false);
          setCurrentUser(null);
        }
      } catch {
        // Network or server reload — wait for retry
      }
    };
    verifySession();
    return () => {
      isMounted = false;
    };
  }, []);

  const handleLoginSuccess = useCallback(
    (_tokenOrUnused: string, user: { username: string }, csrfToken?: string) => {
      setCsrfToken(csrfToken || null);
      setSessionToken('cookie-session');
      setCurrentUser(user);
      setIsAuthenticated(true);
      if (onAuthenticatedFetch) {
        onAuthenticatedFetch();
      }
    },
    [onAuthenticatedFetch]
  );

  const handleLogout = useCallback(async () => {
    const csrf = getCsrfToken();
    try {
      await fetch('/api/auth/logout', {
        method: 'POST',
        credentials: 'same-origin',
        headers: {
          'Content-Type': 'application/json',
          'X-Requested-With': 'FerrousPanel-UI',
          ...(csrf ? { 'X-CSRF-Token': csrf } : {})
        },
        body: JSON.stringify({})
      });
    } catch {
      // ignore network error during logout
    } finally {
      setCsrfToken(null);
      setSessionToken(null);
      setCurrentUser(null);
      setIsAuthenticated(false);
    }
  }, []);

  return {
    sessionToken,
    isAuthenticated,
    currentUser,
    handleLoginSuccess,
    handleLogout
  };
}
