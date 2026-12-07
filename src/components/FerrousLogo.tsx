import React from 'react';

interface FerrousLogoProps {
  size?: 'sm' | 'md' | 'lg' | 'xl';
  showWordmark?: boolean;
  className?: string;
}

export const FerrousLogo: React.FC<FerrousLogoProps> = ({
  size = 'md',
  showWordmark = true,
  className = ''
}) => {
  const dimensions = {
    sm: 'w-7 h-7',
    md: 'w-8 h-8',
    lg: 'w-11 h-11',
    xl: 'w-14 h-14'
  }[size];

  const textSize = {
    sm: 'text-base',
    md: 'text-lg',
    lg: 'text-xl',
    xl: 'text-2xl'
  }[size];

  return (
    <span className={`inline-flex items-center gap-2.5 select-none ${className}`}>
      <svg
        viewBox="0 0 64 64"
        fill="none"
        xmlns="http://www.w3.org/2000/svg"
        className={`${dimensions} shrink-0`}
        aria-hidden="true"
      >
        <defs>
          <linearGradient
            id="fp-react-hex-grad"
            x1="10"
            y1="6"
            x2="54"
            y2="58"
            gradientUnits="userSpaceOnUse"
          >
            <stop offset="0%" stopColor="#FB923C" />
            <stop offset="100%" stopColor="#EA580C" />
          </linearGradient>
        </defs>
        {/* Forged Hex-Core Frame & Control Monogram */}
        <polygon points="32,3 57,17.5 57,46.5 32,61 7,46.5 7,17.5" fill="url(#fp-react-hex-grad)" />
        <polygon points="32,8 52,19.5 52,44.5 32,56 12,44.5 12,19.5" fill="#0F172A" />
        <path d="M22 18 H44 L41 24 H28.5 V29.5 H39.5 V35 H28.5 V47 H22 Z" fill="#F8FAFC" />
        <path d="M34.5 37 H43.5 V43.5 L40 47 H34.5 Z" fill="#F97316" />
      </svg>
      {showWordmark && (
        <span
          className={`${textSize} font-bold tracking-tight text-slate-900 dark:text-slate-100 whitespace-nowrap font-display`}
        >
          Ferrous<span className="text-orange-600 dark:text-orange-500">Panel</span>
        </span>
      )}
    </span>
  );
};
