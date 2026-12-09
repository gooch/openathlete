import { useGetMeQuery } from '@/api/user';
import { useAuthContext } from '@/contexts/auth';
import { getPath } from '@/routes/paths';
import { rememberReturnTo } from '@/utils/return-to';
import { useCallback, useEffect, useState } from 'react';
import { useLocation, useNavigate, useSearchParams } from 'react-router-dom';

const PLAN_TOKEN_STORAGE_KEY = 'pendingPlanToken';

type Props = {
  children: React.ReactNode;
};

export function AuthGuard({ children }: Props) {
  const navigate = useNavigate();
  const { pathname, search, hash } = useLocation();
  const [searchParams] = useSearchParams();

  const { authenticated } = useAuthContext();
  const { data: user, isLoading } = useGetMeQuery();

  const [checked, setChecked] = useState(false);

  const check = useCallback(() => {
    if (!authenticated) {
      // Brought back here once signed in
      rememberReturnTo(`${pathname}${search}${hash}`);
      const planToken = searchParams.get('planToken');
      if (planToken) {
        sessionStorage.setItem(PLAN_TOKEN_STORAGE_KEY, planToken);
        navigate(`${getPath(['auth', 'login'])}?planToken=${planToken}`);
      } else {
        navigate(getPath(['auth', 'login']));
      }
      return;
    }

    if (isLoading) return;

    if (user) {
      if (
        !user.onboardingCompleted &&
        pathname !== getPath(['dashboard', 'onboarding'])
      ) {
        rememberReturnTo(`${pathname}${search}${hash}`);
        // Nothing shows until the onboarding is the location: the page
        // asked for has redirects of its own (the dashboard root opens the
        // calendar), and the last one to land would win
        setChecked(false);
        navigate(getPath(['dashboard', 'onboarding']));
        return;
      }
      setChecked(true);
      return;
    }

    if (authenticated) {
      setChecked(true);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [authenticated, navigate, user, isLoading, pathname]);

  useEffect(() => {
    check();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [authenticated, user, isLoading, pathname]);

<<<<<<< HEAD:reference/apps/web/src/guards/auth/auth-guard.tsx
  const atOnboarding = pathname === getPath(['dashboard', 'onboarding']);
  useEffect(() => {
    if (atOnboarding && authenticated && user) setChecked(true);
  }, [atOnboarding, authenticated, user]);

  if (!checked) {
=======
  // A dashboard child can redirect too. Do not mount it while onboarding wins.
  if (
    !checked ||
    (user &&
      !user.onboardingCompleted &&
      pathname !== getPath(['dashboard', 'onboarding']))
  ) {
>>>>>>> c5b81282 (fix(auth): keep dashboard redirects behind unfinished onboarding):apps/web/src/guards/auth/auth-guard.tsx
    return null;
  }

  return children;
}
